//! Verification inventory. Follow the checker's reached edges, including std.
use super::qualified_name;
use serde_json::{Value, json};
use std::collections::HashSet;

// Exclude disconnected blocks used only to type-check unreachable source.
// Follow both successors unless the checker has independent branch evidence.
fn guard_blocks(check: &hue::Check, id: usize) -> Vec<usize> {
    use hue::ir::Terminator;
    let blocks = &check.functions[id].blocks;
    if !blocks
        .iter()
        .any(|b| matches!(b.end, Terminator::RequirementFailed))
    {
        return Vec::new();
    }
    let mut pending = vec![0];
    let mut seen = vec![false; blocks.len()];
    let mut guards = Vec::new();
    let proofs = check.proven_branches(id);
    while let Some(block) = pending.pop() {
        if std::mem::replace(&mut seen[block], true) {
            continue;
        }
        match blocks[block].end {
            Terminator::Goto(next) => pending.push(next),
            Terminator::Branch { yes, no, .. } => {
                if matches!(blocks[no].end, Terminator::RequirementFailed) {
                    guards.push(block);
                }
                match proofs.iter().find(|p| p.block == block) {
                    Some(p) => pending.push(if p.taken { yes } else { no }),
                    None => pending.extend([no, yes]),
                }
            }
            _ => {}
        }
    }
    guards
}

enum Site {
    Conditional,
    Unchecked,
    Inactive,
    InactiveUnchecked,
    Missing,
}

#[derive(Default)]
pub(super) struct Locations {
    pub first: Option<hue::diag::Span>,
    pub first_unchecked: Option<hue::diag::Span>,
    pub sites: std::collections::BTreeMap<String, hue::diag::Span>,
}

/// Describe one native edge in a form that can be reviewed without trusting
/// the declaration itself.  This deliberately records unknown ownership and
/// lifetime as obligations.  A C declaration is never proof that the callee
/// obeys them.
fn foreign_boundary(result: &hue::Check, id: usize, name: &str) -> Option<Value> {
    let function = &result.functions[id];
    let signature = &function.signature;
    let foreign = signature.foreign;
    let interface = signature.ffi.as_deref();
    if foreign.is_none() && interface.is_none() {
        return None;
    }

    let c_abi = foreign.map_or(result.project.c_abi, |foreign| foreign.abi);
    let calling_convention = interface.map_or("C", |ffi| match ffi.abi {
        hue::syntax::FfiAbi::C => "C",
        hue::syntax::FfiAbi::System => "System",
    });
    let symbol = interface
        .map(|ffi| ffi.symbol.as_str())
        .unwrap_or(&signature.name);
    let direction = match (foreign.is_some(), interface.is_some_and(|ffi| ffi.export)) {
        (true, true) => "bidirectional",
        (true, false) => "hue_to_native",
        (false, true) => "native_to_hue",
        (false, false) => return None,
    };

    let type_shape = |ty: &hue::ir::Type| {
        let (kind, mutable, inner) = match ty {
            hue::ir::Type::RawPtr { mutable, inner } | hue::ir::Type::Ptr { mutable, inner } => (
                if matches!(
                    inner.as_ref(),
                    hue::ir::Type::COpaque { .. } | hue::ir::Type::Unit
                ) {
                    "opaque_handle"
                } else {
                    "pointer"
                },
                Some(*mutable),
                Some(inner.as_ref()),
            ),
            hue::ir::Type::Function { .. } => ("callback", None, None),
            _ => ("value", None, None),
        };
        let mut value = json!({
            "hue_type": ty.to_string(),
            "kind": kind,
            "ownership": match kind {
                "opaque_handle" => "borrowed_or_owned_by_explicit_effects",
                "pointer" => "borrowed_for_call_only",
                "callback" => "borrowed_for_call_only",
                _ => "copied_by_value",
            },
            "lifetime": match kind {
                "opaque_handle" => "until_explicit_release_effect",
                "pointer" => "call_only_unless_contract_says_otherwise",
                "callback" => "call_only_unless_spawned_callback_contract",
                _ => "value_lifetime",
            },
        });
        if let Some(mutable) = mutable {
            value["mutable"] = json!(mutable);
        }
        if let Some(inner) = inner {
            value["pointee"] = json!(inner.to_string());
        }
        value
    };
    let mut parameters: Vec<_> = signature
        .params
        .iter()
        .enumerate()
        .map(|(index, parameter)| {
            let mut value = type_shape(&parameter.ty);
            value["index"] = json!(index);
            value["name"] = json!(parameter.name);
            value
        })
        .collect();
    let callbacks: Vec<_> = signature
        .params
        .iter()
        .enumerate()
        .filter_map(|(index, parameter)| {
            let hue::ir::Type::Function {
                params,
                ret,
                allocation,
            } = &parameter.ty
            else {
                return None;
            };
            Some(json!({
                "parameter": index,
                "name": parameter.name,
                "signature": format!("{}", parameter.ty),
                "parameters": params.iter().map(ToString::to_string).collect::<Vec<_>>(),
                "return": ret.to_string(),
                "may_allocate": *allocation == hue::syntax::AllocationEffect::MayAllocate,
                "ownership": "callback pointer; lifetime must be covered by the call or spawn contract",
            }))
        })
        .collect();
    let mut effects = json!(signature.permission_frame);
    if let Some(frame) = signature.permission_frame.as_deref() {
        effects["clauses"] = result
            .sources
            .files
            .get(frame.span.file)
            .and_then(|file| file.text.get(frame.span.start..frame.span.end))
            .map_or(Value::Null, |text| json!(text.replace("\r\n", "\n")));
        effects.as_object_mut().unwrap().remove("span");
    }
    let is_loan_open = effects["handle"]["Loan"].is_object();
    let loan_close_parameter = effects["handle"]["EndLoan"]["parameter"].as_u64().map(|n| n as usize);
    let mut return_shape = type_shape(&signature.ret);
    let mut ownership_parameters = signature.params.iter().map(|parameter| type_shape(&parameter.ty)).collect::<Vec<_>>();
    if is_loan_open {
        return_shape["ownership"] = json!("exclusive_foreign_loan");
        return_shape["lifetime"] = json!("until_matching_endloan_on_nonnull_path");
    }
    if let Some(index) = loan_close_parameter {
        for shape in [&mut parameters[index], &mut ownership_parameters[index]] {
            shape["ownership"] = json!("consumes_foreign_loan_token_not_storage");
            shape["lifetime"] = json!("invalidates_all_loan_aliases");
        }
    }
    let requirements: Vec<_> = signature
        .requires
        .iter()
        .filter_map(|expr| {
            result
                .sources
                .files
                .get(expr.span.file)
                .and_then(|file| file.text.get(expr.span.start..expr.span.end))
                .map(|text| text.replace("\r\n", "\n"))
        })
        .collect();
    let guarantees: Vec<_> = signature
        .ensures
        .iter()
        .filter_map(|expr| {
            result
                .sources
                .files
                .get(expr.span.file)
                .and_then(|file| file.text.get(expr.span.start..expr.span.end))
                .map(|text| text.replace("\r\n", "\n"))
        })
        .collect();
    let conditional = result
        .summaries
        .get(id)
        .is_some_and(|summary| summary.has_assumptions())
        || foreign.is_some_and(|foreign| foreign.trust.is_some())
        || interface.is_some_and(|ffi| ffi.trusted_caller);
    let status = if conditional {
        "conditional"
    } else if foreign.is_none()
        && result
            .summaries
            .get(id)
            .is_some_and(|s| s.independently_verified())
    {
        "verified"
    } else {
        "unproven"
    };
    let trust = json!({
        "status": status,
        "foreign_contract": foreign.and_then(|foreign| foreign.trust.map(|trust| json!(trust))),
        "trusted_native_caller": interface.is_some_and(|ffi| ffi.trusted_caller),
        "requires_review": true,
        "reason": "native code is outside Hue's proof model",
    });
    Some(json!({
        "id": format!("boundary:{name}"),
        "function": name,
        "direction": direction,
        "abi": {
            "data_model": c_abi.name(),
            "calling_convention": calling_convention,
            "target": result.project.source_os.name(),
        },
        "symbol": symbol,
        "library": interface.and_then(|ffi| ffi.library.as_ref()).map(|library| json!({
            "source": library.source,
            "link_name": library.link_name,
            "kind": library.kind,
        })),
        "signature": {
            "parameters": parameters,
            "return": return_shape,
        },
        "callbacks": callbacks,
        "ownership": {
            "contract": "explicit effects and adapter documentation required",
            "parameters": ownership_parameters,
            "return": return_shape,
        },
        "lifetime": {
            "retention": "unknown unless explicitly covered by a reviewed contract",
            "borrowed_views": "call-only unless the contract says otherwise",
            "opaque_handles": "caller must use the declared acquire, borrow and release effects",
            "scoped_native_loan": if is_loan_open { json!("native opener promises a nullable, aligned, initialized, exclusive object disjoint from all live Hue views; validity ends at matching EndLoan") } else if loan_close_parameter.is_some() { json!("close ends exclusive access without freeing the storage or retaining a Hue reference") } else { Value::Null },
        },
        "trust": trust,
        "effects": effects,
        "raw_caller_assumptions": {
            "requires": requirements,
            "ensures": guarantees,
            "alignment_and_layout": "caller and callee must use the generated ABI layout",
            "validity": "pointers and handles must be live, aligned and valid for the declared extent",
        },
        "unwinding": {
            "no_unwind": true,
            "crosses_boundary": false,
            "rule": "catch exceptions, panics, longjmp and other incompatible unwinding before crossing the C ABI",
        },
        "conditional": conditional,
    }))
}

pub(super) fn manifest(
    result: &hue::Check,
    external: Option<&crate::toolchain::Target>,
) -> (Value, Locations) {
    let function_name = |id: usize| qualified_name(result, id);
    let location = |span: hue::diag::Span| result.sources.location(span);
    let function_count = result.functions.len();
    let foreign_boundaries: Vec<_> = (0..function_count)
        .filter_map(|id| foreign_boundary(result, id, &function_name(id)))
        .collect();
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
    let mut inactive_site_ids_by_function = vec![Vec::<String>::new(); function_count];
    let mut unchecked_site_ids_by_function = vec![Vec::<String>::new(); function_count];
    let mut inactive_unchecked_site_ids_by_function = vec![Vec::<String>::new(); function_count];
    let mut missing_site_ids_by_function = vec![Vec::<String>::new(); function_count];
    let mut conditional_site_count = 0usize;
    let mut inactive_site_count = 0usize;
    let mut unchecked_site_count = 0usize;
    let mut inactive_unchecked_site_count = 0usize;
    let mut missing_contract_count = 0usize;
    let mut locations = Locations::default();
    let mut add_site =
        |id: String, owners: &[usize], span: hue::diag::Span, kind: Site, mut entry: Value| {
            match kind {
                Site::Unchecked | Site::InactiveUnchecked => {
                    locations.first_unchecked.get_or_insert(span);
                }
                _ => {
                    // Keep `first` tied to the existing trust/external-code
                    // policy. Unchecked policy has its own first location.
                    locations.first.get_or_insert(span);
                }
            }
            locations.sites.insert(id.clone(), span);
            let (counts, by_function) = match kind {
                Site::Conditional => (&mut conditional_site_count, &mut site_ids_by_function),
                Site::Unchecked => (
                    &mut unchecked_site_count,
                    &mut unchecked_site_ids_by_function,
                ),
                Site::Inactive => (&mut inactive_site_count, &mut inactive_site_ids_by_function),
                Site::InactiveUnchecked => (
                    &mut inactive_unchecked_site_count,
                    &mut inactive_unchecked_site_ids_by_function,
                ),
                Site::Missing => (
                    &mut missing_contract_count,
                    &mut missing_site_ids_by_function,
                ),
            };
            *counts += 1;
            for &owner in owners {
                by_function[owner].push(id.clone());
            }
            entry["id"] = Value::String(id);
            if let Some(text) = result
                .sources
                .files
                .get(span.file)
                .and_then(|file| file.text.get(span.start..span.end))
            {
                entry["source"] = Value::String(text.replace("\r\n", "\n"));
            }
            sites.push(entry);
        };
    let source_text = |expr: &hue::ir::Expr| {
        result
            .sources
            .files
            .get(expr.span.file)
            .and_then(|file| file.text.get(expr.span.start..expr.span.end))
            .map(|text| text.replace("\r\n", "\n"))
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
            let declaration = result.project.functions[id].span;
            add_site(
                stable_id("foreign-contract", span),
                &[id],
                span,
                Site::Conditional,
                json!({
                    "kind": "foreign_contract",
                    "status": "conditional",
                    "scope": "foreign declaration and each reached caller",
                    "function": name.clone(),
                    "location": location(function.signature.declaration),
                    "trust_location": foreign.trust_span.map(location),
                    "reason": "foreign implementation is outside Hue's proof model",
                    "premise": trust,
                    "interface": function.signature.ffi,
                    "declaration": result.sources.files.get(declaration.file)
                        .and_then(|file| file.text.get(declaration.start..declaration.end))
                        .map(|text| text.replace("\r\n", "\n")),
                    "postconditions": function.signature.ensures.iter().filter_map(|expr| {
                        let span = expr.span;
                        result.sources.files.get(span.file)?.text.get(span.start..span.end)
                    }).collect::<Vec<_>>(),
                    "guarantees": ["declared foreign contract behavior"],
                }),
            );
        } else if function.signature.foreign.is_some() {
            let span = function.signature.declaration;
            add_site(
                stable_id("foreign-uncontracted", span),
                &[id],
                span,
                Site::Missing,
                json!({
                    "kind": "foreign_uncontracted",
                    "status": "UNPROVEN",
                    "scope": "foreign declaration and each potential caller",
                    "function": name.clone(),
                    "location": location(span),
                    "reason": "the foreign ABI declaration has no trusted memory contract",
                    "guarantees": [],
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
                &[id],
                span,
                Site::Conditional,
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
        let mut inline_spans = Vec::new();
        for instruction in function.blocks.iter().flat_map(|block| &block.instructions) {
            let hue::ir::InstrKind::Trust(condition, reason) = &instruction.kind else {
                continue;
            };
            let span = instruction.span;
            let reached = report.is_some_and(|r| r.local_trust.contains(&span));
            let premise = result
                .sources
                .files
                .get(condition.span.file)
                .and_then(|f| f.text.get(condition.span.start..condition.span.end))
                .map(|text| text.replace("\r\n", "\n"));
            add_site(
                stable_id("local-trust", span),
                &[id],
                span,
                if reached {
                    Site::Conditional
                } else {
                    Site::Inactive
                },
                json!({
                    "kind": "local_trust",
                    "status": if reached { "conditional" } else { "INACTIVE" },
                    "reachable": reached,
                    "scope": "this comparison at the statement on each path reaching it",
                    "function": name.clone(),
                    "location": location(span),
                    "reason": reason,
                    "premise": premise,
                    "guarantees": if reached { vec!["conditional on the scalar comparison"] } else { vec![] },
                }),
            );
        }
        for instruction in function.blocks.iter().flat_map(|block| &block.instructions) {
            let hue::ir::InstrKind::UncheckedRead(local_id, value, reason) = &instruction.kind
            else {
                continue;
            };
            let span = instruction.span;
            let reached = report.is_some_and(|r| r.unchecked_bounds.contains(&span));
            let hue::ir::ExprKind::Index(base, index) = &value.kind else {
                unreachable!("unchecked statements lower to one array read")
            };
            let hue::ir::Type::Inline(_, length) = &base.ty else {
                unreachable!("unchecked reads require fixed arrays")
            };
            let entry = json!({
                "kind": "unchecked_bounds",
                "status": if reached { "UNVERIFIED" } else { "INACTIVE" },
                "reachable": reached,
                "scope": "one fixed-array integer read",
                "category": "bounds",
                "function": name.clone(),
                "location": location(span),
                "reason": reason,
                "local": local_id,
                "operation": "index",
                "value_source": source_text(value),
                "base_type": base.ty.to_string(),
                "index_type": index.ty.to_string(),
                "base_source": source_text(base),
                "index_source": source_text(index),
                "bound": {"lower_inclusive": 0, "upper_exclusive": length},
                "guarantees": [],
            });
            add_site(
                stable_id("unchecked-bounds", span),
                &[id],
                span,
                if reached {
                    Site::Unchecked
                } else {
                    Site::InactiveUnchecked
                },
                entry,
            );
        }
        super::lint::visit_inline_c(function, |_, span| inline_spans.push(span));
        for span in inline_spans {
            let reached = report.is_some_and(|report| report.trusted_c.contains(&span));
            if reached {
                continue;
            }
            add_site(
                stable_id("trusted-c-inactive", span),
                &[id],
                span,
                Site::Inactive,
                json!({
                    "kind": "trusted_c",
                    "status": "INACTIVE",
                    "reachable": false,
                    "scope": "statically present trusted C expression on an unreachable path",
                    "function": name.clone(),
                    "location": location(span),
                    "reason": "the verifier did not reach this trusted C expression on any checked path",
                    "guarantees": [],
                }),
            );
        }
        if let Some(report) = report {
            for span in &report.trusted_c {
                add_site(
                    stable_id("trusted-c", *span),
                    &[id],
                    *span,
                    Site::Conditional,
                    json!({
                        "kind": "trusted_c",
                        "status": "conditional",
                        "reachable": true,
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
                    &[id],
                    *span,
                    Site::Conditional,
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
        let owners: Vec<_> = active
            .iter()
            .enumerate()
            .filter(|(id, enabled)| {
                **enabled
                    && result.project.functions[*id].module == module
                    && (result.functions[*id].signature.foreign.is_some()
                        || result
                            .reports
                            .get(*id)
                            .is_some_and(|report| !report.trusted_c.is_empty()))
            })
            .map(|(id, _)| id)
            .collect();
        if !result.is_trust_audit_root(module) && owners.is_empty() {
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
            let site_id = format!(
                "{kind}:{module_name}:{}:{}",
                loc["line"].as_u64().unwrap_or_default(),
                loc["column"].as_u64().unwrap_or_default()
            );
            let dependencies: Vec<_> = owners.iter().map(|id| function_name(*id)).collect();
            add_site(
                site_id,
                &owners,
                span,
                Site::Conditional,
                json!({
                    "kind": kind,
                    "status": "conditional",
                    "scope": "external C module",
                    "module": module_name.clone(),
                    "location": loc,
                    "reason": "external C source is outside Hue's proof model",
                    "depends_on": dependencies,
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
            &[],
            *span,
            Site::Conditional,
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
    if let Some(target) = external
        && target.has_native_inputs()
    {
        add_site(
            format!("external-target:{}", target.name),
            &[],
            hue::diag::Span::default(),
            Site::Conditional,
            json!({
                "kind":"external_target", "status":"conditional", "scope":"native startup, adapters and libraries",
                "name":target.name, "location":location(hue::diag::Span::default()),
                "reason":"native objects and source are outside Hue's proof model",
                "guarantees":["honor the declared ABI and memory effects", "no unwinding or unapproved reentry"],
                "inputs":target.input_inventory(),
            }),
        );
    }
    let mut conditional: Vec<bool> = site_ids_by_function
        .iter()
        .map(|sites| !sites.is_empty())
        .collect();
    let mut unverified: Vec<bool> = unchecked_site_ids_by_function
        .iter()
        .enumerate()
        .map(|(id, sites)| {
            !sites.is_empty()
                || result
                    .summaries
                    .get(id)
                    .is_some_and(|summary| summary.status == hue::VerificationStatus::Unverified)
        })
        .collect();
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
            if active[id]
                && !unverified[id]
                && actual_callees[id].iter().any(|callee| unverified[*callee])
            {
                unverified[id] = true;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let mut function_entries = Vec::new();
    let mut runtime_checks = Vec::new();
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
        } else if report.is_none()
            || result.summaries.get(id).is_none_or(|s| s.status == hue::VerificationStatus::Unavailable)
            || !missing_site_ids_by_function[id].is_empty()
        {
            "UNAVAILABLE"
        } else if unverified[id] {
            "UNVERIFIED"
        } else if conditional[id] {
            "CONDITIONAL"
        } else {
            "VERIFIED"
        };
        let closure = |marked: &[bool], direct: &[Vec<String>]| {
            let mut seen = HashSet::new();
            let mut stack = if marked[id] { vec![id] } else { Vec::new() };
            let mut sites = Vec::new();
            let mut dependencies = Vec::new();
            while let Some(current) = stack.pop() {
                if !seen.insert(current) {
                    continue;
                }
                if current != id {
                    dependencies.push(function_name(current));
                }
                sites.extend(direct[current].iter().cloned());
                stack.extend(
                    actual_callees[current]
                        .iter()
                        .copied()
                        .filter(|&callee| marked[callee]),
                );
            }
            sites.sort();
            sites.dedup();
            dependencies.sort();
            dependencies.dedup();
            (sites, dependencies)
        };
        let (transitive_sites, transitive_dependencies) =
            closure(&conditional, &site_ids_by_function);
        let (transitive_unchecked_sites, transitive_unverified_dependencies) =
            closure(&unverified, &unchecked_site_ids_by_function);
        let direct_dependencies: Vec<_> = actual_callees[id]
            .iter()
            .map(|callee| function_name(*callee))
            .collect();
        let direct_conditional_dependencies: Vec<_> = actual_callees[id]
            .iter()
            .filter(|callee| conditional[**callee])
            .map(|callee| function_name(*callee))
            .collect();
        let direct_unverified_dependencies: Vec<_> = actual_callees[id]
            .iter()
            .filter(|callee| unverified[**callee])
            .map(|callee| function_name(*callee))
            .collect();
        let declaration = result.functions[id].signature.declaration;
        // Guard sites belong to the checked CFG, separately from trust
        // dependencies. Specialization can erase additional runtime guards.
        for block in guard_blocks(result, id) {
            let hue::ir::Terminator::Branch { condition, .. } =
                &result.functions[id].blocks[block].end
            else {
                unreachable!("only branch blocks can have a terminating guard");
            };
            let evidence = result
                .proven_branches(id)
                .iter()
                .find(|proof| proof.block == block);
            let outcome = match evidence {
                Some(proof) if proof.taken => "proven_true",
                Some(_) => "proven_false",
                None => "undetermined",
            };
            runtime_checks.push(json!({
                "function": function_name(id),
                "condition": location(condition.span),
                "failure": "terminate",
                "outcome": outcome,
                "pure": evidence.map(|proof| proof.condition_is_pure),
            }));
        }
        let optimizer_ranges: Vec<_> = if status == "VERIFIED"
            && result.summaries.get(id).is_some_and(|s| s.independently_verified()) {
            report.into_iter().flat_map(|r| r.arithmetic_ranges()).map(|fact| json!({
                "location": location(fact.span),
                "operation": format!("{:?}", fact.op),
                "signed": fact.int.signed,
                "width": fact.int.bits,
                "left": [fact.left_min, fact.left_max],
                "right": [fact.right_min, fact.right_max],
                "eligible_width": fact.narrow_type().map(|i| i.bits),
                "eligible_signed": fact.narrow_type().map(|i| i.signed),
                "exact_positive_divisor": fact.exact_positive_divisor(),
            })).collect()
        } else { Vec::new() };
        let mut entry = json!({
            "id": format!("function:{}", function_name(id)),
            "function": function_name(id),
            "status": status,
            "location": location(declaration),
            "direct_sites": site_ids_by_function[id],
            "inactive_sites": inactive_site_ids_by_function[id],
            "direct_unchecked_sites": unchecked_site_ids_by_function[id],
            "inactive_unchecked_sites": inactive_unchecked_site_ids_by_function[id],
            "missing_sites": missing_site_ids_by_function[id],
            "transitive_sites": transitive_sites,
            "transitive_unchecked_sites": transitive_unchecked_sites,
            "direct_dependencies": direct_dependencies,
            "direct_conditional_dependencies": direct_conditional_dependencies,
            "direct_unverified_dependencies": direct_unverified_dependencies,
            "transitive_conditional_dependencies": transitive_dependencies,
            "transitive_unverified_dependencies": transitive_unverified_dependencies,
            "proven_obligations": if status == "VERIFIED" { report.map_or(0, |r| r.proven) } else { 0 },
            "conditional_obligations": if status == "CONDITIONAL" { report.map_or(0, |r| r.proven) } else { 0 },
            "unverified_obligations": if status == "UNVERIFIED" { report.map_or(0, |r| r.proven) } else { 0 },
            "diagnostics": report.map_or(0, |report| report.diagnostics.len()),
            "effects": result.summaries.get(id).map(|summary| summary.effects),
            "proof_sites": report.into_iter().flat_map(|report| &report.proven_sites).map(|site| json!({
                "code": site.code,
                "function_proof_context": status,
                "location": location(site.span),
                "source": result.sources.files.get(site.span.file).and_then(|file| file.text.get(site.span.start..site.span.end)).map(|text|text.replace("\r\n","\n")),
            })).collect::<Vec<_>>(),
        });
        if !optimizer_ranges.is_empty() {
            entry["optimizer_ranges"] = json!(optimizer_ranges);
        }
        if result.functions[id].signature.foreign.is_none()
            && let Some(frame) = &result.functions[id].signature.permission_frame
        {
            let mut effects = json!(frame);
            if let Some(borrows) = effects["handle_borrows"].as_array_mut() {
                for borrow in borrows {
                    if let Some(closer) = borrow["closer"].as_u64() {
                        borrow["closer_name"] = json!(function_name(closer as usize));
                    }
                }
            }
            entry["checked_effects"] = effects;
        }
        function_entries.push(entry);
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
    let unverified_functions = function_entries
        .iter()
        .filter(|entry| entry["status"] == "UNVERIFIED")
        .count();
    let count = |key: &str| {
        function_entries
            .iter()
            .filter_map(|f| f[key].as_u64())
            .sum::<u64>()
    };
    let status = if rejected_functions != 0 || !result.diagnostics.is_empty() {
        "REJECTED"
    } else if unavailable_functions != 0 {
        "INCOMPLETE"
    } else if unchecked_site_count != 0 || unverified_functions != 0 {
        "UNVERIFIED"
    } else if conditional_site_count != 0 || conditional_functions != 0 {
        "CONDITIONAL"
    } else {
        "VERIFIED"
    };
    let manifest = json!({
        "schema": "hue.verification-audit.v1",
        "target": {
            "environment": match result.project.target {
                hue::resolve::TargetKind::Hosted => "hosted",
                hue::resolve::TargetKind::Freestanding => "freestanding",
            },
            "source_os": result.project.source_os.name(),
            "abi": result.project.c_abi,
            "firmware": result.project.firmware_target().map(|target| target.name()),
            "ape": result.project.ape,
        },
        "status": status,
        "summary": {
            "functions": function_entries.len(),
            "foreign_boundaries": foreign_boundaries.len(),
            "fully_proven_functions": function_entries.iter().filter(|entry| entry["status"] == "VERIFIED").count(),
            "conditional_functions": conditional_functions,
            "unverified_functions": unverified_functions,
            "rejected_functions": rejected_functions,
            "unavailable_functions": unavailable_functions,
            "proven_obligations": count("proven_obligations"),
            "conditional_obligations": count("conditional_obligations"),
            "unverified_obligations": count("unverified_obligations"),
            "conditional_sites": conditional_site_count,
            "inactive_trust_sites": inactive_site_count,
            "unchecked_sites": unchecked_site_count,
            "inactive_unchecked_sites": inactive_unchecked_site_count,
            "missing_contracts": missing_contract_count,
            "terminating_checks": runtime_checks.len(),
            "unsupported_categories": ["unchecked_initialization", "unchecked_alignment", "unchecked_lifetime", "unchecked_aliasing", "unchecked_overflow"],
            "supported_unchecked_categories": ["bounds"],
        },
        "functions": function_entries,
        "foreign_boundaries": foreign_boundaries,
        "terminating_checks": runtime_checks,
        "sites": sites,
        "policy": {
            "trust_is_conditional": true,
            "unchecked_supported": true,
            "supported_unchecked_categories": ["bounds"],
            "runtime_instrumentation": "not emitted by verify",
        },
    });
    (manifest, locations)
}

pub(super) fn print(manifest: &Value) {
    println!(
        "Verification audit {} | {} conditional site(s) | {} unchecked site(s) | {} inactive unchecked site(s) | {} inactive trust site(s) | {} missing contract(s)",
        manifest["status"].as_str().unwrap_or("UNAVAILABLE"),
        manifest["summary"]["conditional_sites"],
        manifest["summary"]["unchecked_sites"],
        manifest["summary"]["inactive_unchecked_sites"],
        manifest["summary"]["inactive_trust_sites"],
        manifest["summary"]["missing_contracts"],
    );
    if let Some(diff)=manifest.get("diff") {
        println!("Audit diff: {} assumption-site change(s), {} function change(s)",diff["summary"]["site_changes"],diff["summary"]["function_changes"]);
        for entry in diff["site_changes"].as_array().into_iter().flatten() {
            println!("  {} site {}",entry["kind"].as_str().unwrap_or("?"),entry["id"].as_str().unwrap_or("?"));
        }
        for entry in diff["function_changes"].as_array().into_iter().flatten() {
            println!("  {} {}",entry["kind"].as_str().unwrap_or("?"),entry["id"].as_str().unwrap_or("?"));
        }
    }
    for guard in manifest["terminating_checks"]
        .as_array()
        .into_iter()
        .flatten()
    {
        println!(
            "  check {} at {}:{} ({})",
            guard["function"].as_str().unwrap_or("?"),
            guard["condition"]["path"].as_str().unwrap_or("?"),
            guard["condition"]["line"],
            guard["outcome"].as_str().unwrap_or("?")
        );
    }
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
        for field in ["transitive_sites", "transitive_unchecked_sites"] {
            if entry[field]
                .as_array()
                .is_some_and(|sites| !sites.is_empty())
            {
                println!(
                    "  {} depends on {}",
                    entry["function"].as_str().unwrap_or("?"),
                    entry[field]
                );
            }
        }
    }
}
