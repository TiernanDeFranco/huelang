use hue::{
    Check,
    diag::{Diagnostic, Related, Span},
    ir::{Expr, ExprKind as E, Function, InstrKind as I, MemoryPredicate, Terminator, Type},
    syntax::{AssignOp, BinOp, TokenKind, TypeKind, lex},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, OpenOptions},
    io::{self, Write},
    path::Path,
    time::SystemTime,
};

struct Warning {
    note: Diagnostic,
    edit: Option<Edit>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Edit {
    span: Span,
    replacement: &'static str,
}

pub(super) fn run(
    mut check: Check,
    structured: bool,
    fix: bool,
    timings: Option<Vec<Value>>,
    recheck: impl FnOnce(String) -> Check,
) -> Result<bool, String> {
    let mut warnings = collect(&check);
    let mut fixed = 0;
    if fix && check.diagnostics.is_empty() && check.project.std_root != Some(0) {
        let source = check.project.modules[0].file;
        let file = &check.sources.files[source];
        let mut edits: Vec<_> = warnings
            .iter()
            .filter_map(|warning| warning.edit)
            .filter(|edit| edit.span.file == source)
            .collect();
        edits.sort_unstable_by_key(|edit| (edit.span.start, edit.span.end, edit.replacement));
        edits.dedup();
        if !edits.is_empty()
            && edits
                .windows(2)
                .all(|pair| pair[0].span.end <= pair[1].span.start)
        {
            let mut text = file.text.as_ref().clone();
            for edit in edits.iter().rev() {
                text.replace_range(edit.span.start..edit.span.end, edit.replacement);
            }
            let candidate = recheck(text.clone());
            if candidate.diagnostics.is_empty() {
                replace(&file.path, &file.text, &text).map_err(|error| {
                    format!(
                        "cannot publish lint fixes for {}: {error}",
                        file.path.display()
                    )
                })?;
                fixed = edits.len();
                warnings = collect(&candidate);
                check = candidate;
            }
        }
    }
    let ok = check.diagnostics.is_empty();
    if structured {
        let warnings: Vec<_> = warnings.iter().map(|warning| {
            let mut data = warning.note.json(&check.sources);
            data["severity"] = "warning".into();
            if let Some(edit) = warning.edit {
                data["fix"] = json!({"range": edit.span, "location": check.sources.location(edit.span), "replace_with": edit.replacement});
            }
            data
        }).collect();
        let diagnostics: Vec<_> = check
            .diagnostics
            .iter()
            .map(|d| d.json(&check.sources))
            .collect();
        let mut output =
            json!({"ok": ok, "diagnostics": diagnostics, "warnings": warnings, "fixed": fixed});
        if let Some(timings) = timings {
            output["timings"] = json!(timings);
        }
        println!("{output}");
    } else {
        for diagnostic in &check.diagnostics {
            eprint!("{}", diagnostic.render(&check.sources));
        }
        for warning in &warnings {
            eprint!(
                "{}",
                warning
                    .note
                    .render(&check.sources)
                    .replacen("error[", "warning[", 1)
            );
        }
        if fixed != 0 {
            println!("Applied and rechecked {fixed} lint fix(es).");
        }
    }
    Ok(ok)
}

fn collect(check: &Check) -> Vec<Warning> {
    let mut warnings = Vec::new();
    for (function, summary) in check.functions.iter().zip(&check.summaries) {
        let entry = &check.project.functions[function.id];
        if !check.project.is_entry_package(entry.module) || !summary.independently_verified() {
            continue;
        }
        let report = &check.reports[function.id];
        for proof in report
            .proven_sites
            .iter()
            .filter(|proof| proof.code == "HUE-L001")
        {
            let mut note = Diagnostic::error(
                "HUE-L001",
                "Precondition already follows from facts at function entry",
                proof.span,
            );
            let clauses = &entry.function.requires;
            let position = clauses.iter().position(|clause| clause.span == proof.span);
            if let Some(position) = position {
                note.known
                    .push("The checker proved this clause before assuming it.".into());
                note.related
                    .extend(
                        clauses[..position]
                            .iter()
                            .rev()
                            .take(4)
                            .map(|clause| Related {
                                span: clause.span,
                                message: "Earlier precondition available to the proof".into(),
                            }),
                    );
            }
            let edit = position.and_then(|position| {
                let previous = clauses.get(position.checked_sub(1)?)?.span;
                removable_clause(check, proof.span, previous, entry.span).map(|span| Edit {
                    span,
                    replacement: "",
                })
            });
            if edit.is_some() {
                note.help
                    .push("Remove the redundant clause and recheck the project.".into());
            }
            warnings.push(Warning { note, edit });
        }
        for branch in check.proven_branches(function.id) {
            let Terminator::Branch { condition, .. } = &function.blocks[branch.block].end else {
                continue;
            };
            // Compiler-generated iterator conditions and match tests may have
            // structural spans. Skip those that don't correspond to a source predicate.
            if condition.span == entry.span || branch.span.start == branch.span.end {
                continue;
            }
            let bounds_guard = matches!(&condition.kind,
                E::Binary(BinOp::Lt, _, right) if matches!(right.kind, E::Len(_)));
            let (code, message) = if bounds_guard && branch.taken {
                ("HUE-L003", "Bounds guard is already proven")
            } else {
                ("HUE-L002", "Condition has only one possible outcome")
            };
            let mut note = Diagnostic::error(code, message, branch.span);
            note.known.push(format!(
                "The condition was {} on all {} checked abstract state(s) reaching this test.",
                branch.taken, branch.states
            ));
            let source = |span: Span| {
                check.sources.files[span.file]
                    .text
                    .get(span.start..span.end)
            };
            if branch.taken
                && let Some(clause) = entry
                    .function
                    .requires
                    .iter()
                    .find(|clause| source(clause.span) == source(branch.span))
            {
                note.related.push(Related {
                    span: clause.span,
                    message: "Matching precondition established at function entry".into(),
                });
            }
            note.reason.push(format!(
                "The {} branch edge cannot be selected here.",
                !branch.taken
            ));
            if branch.condition_is_pure {
                note.help.push(
                    "Keep the reachable branch's scope and remove the redundant test.".into(),
                );
            } else {
                note.help.push(
                    "Preserve evaluation of this condition if simplifying the branch.".into(),
                );
            }
            warnings.push(Warning { note, edit: None });
        }
        for instruction in function.blocks.iter().flat_map(|block| &block.instructions) {
            if let I::Store {
                place,
                value,
                op: AssignOp::Set,
            } = &instruction.kind
                && place.ty.is_copy()
                && matches!((&place.kind, &value.kind), (E::Local(a), E::Local(b)) if a == b)
            {
                let mut note =
                    Diagnostic::error("HUE-L004", "Local is copied into itself", instruction.span);
                note.help
                    .push("Remove the assignment if it is not needed for readability.".into());
                warnings.push(Warning { note, edit: None });
            }
        }
        repeated_assertions(check, function, &mut warnings);
        if check.diagnostics.is_empty() {
            reference_locals(check, function, &mut warnings);
        }
    }
    if check.diagnostics.is_empty() {
        reference_parameters(check, &mut warnings);
    }
    warnings.sort_by(|a, b| {
        let left = a.note.span;
        let right = b.note.span;
        (left.file, left.start, left.end, &a.note.code).cmp(&(
            right.file,
            right.start,
            right.end,
            &b.note.code,
        ))
    });
    warnings.dedup_by(|a, b| a.note.code == b.note.code && a.note.span == b.note.span);
    warnings
}

fn repeated_assertions(check: &Check, function: &Function, warnings: &mut Vec<Warning>) {
    let proofs = &check.reports[function.id].proven_sites;
    for block in &function.blocks {
        for pair in block.instructions.windows(2) {
            let [first, second] = pair else {
                unreachable!()
            };
            let (I::AssertProof(left), I::AssertProof(right)) = (&first.kind, &second.kind) else {
                continue;
            };
            if left.span == right.span || !same_scalar_condition(left, right) {
                continue;
            }
            if ![left.span, right.span].into_iter().all(|span| {
                proofs
                    .iter()
                    .any(|proof| proof.code == "HUE-M009" && proof.span == span)
            }) {
                continue;
            }
            let mut note = Diagnostic::error(
                "HUE-L008",
                "Assertion repeats an established fact",
                second.span,
            );
            note.related.push(Related {
                span: first.span,
                message: "Identical assertion proved here".into(),
            });
            note.reason.push(
                "Both assertions read the same values, with no operation between them.".into(),
            );
            let span = second.span;
            let edit = check.sources.files[span.file]
                .text
                .get(span.start..span.end)
                .filter(|source| {
                    (source.starts_with("#[assert(") || source.starts_with("#assert[") || source.starts_with("#assert "))
                        && source.ends_with(';')
                })
                .map(|_| Edit {
                    span,
                    replacement: "",
                });
            if edit.is_some() {
                note.help
                    .push("Remove the repeated assertion and recheck the project.".into());
            }
            warnings.push(Warning { note, edit });
        }
    }
}

fn same_scalar_condition(left: &Expr, right: &Expr) -> bool {
    if left.ty != right.ty {
        return false;
    }
    match (&left.kind, &right.kind) {
        (E::Local(a), E::Local(b)) => a == b,
        (E::Int(a), E::Int(b)) => a == b,
        (E::Bool(a), E::Bool(b)) => a == b,
        (E::Char(a), E::Char(b)) => a == b,
        (E::Not(a), E::Not(b)) => same_scalar_condition(a, b),
        (E::Binary(a, al, ar), E::Binary(b, bl, br)) => {
            a == b && same_scalar_condition(al, bl) && same_scalar_condition(ar, br)
        }
        _ => false,
    }
}

struct AddressLocal {
    binding: Span,
    initializer: Span,
    backing: Span,
    uses: usize,
    conversions: bool,
}

fn reference_locals(check: &Check, function: &Function, warnings: &mut Vec<Warning>) {
    if !function
        .locals
        .iter()
        .any(|local| matches!(local.ty, Type::RawPtr { .. }))
    {
        return;
    }
    let report = &check.reports[function.id];
    let file = check.project.modules[check.project.functions[function.id].module].file;
    let mut candidates = BTreeMap::new();
    for block in &function.blocks {
        let mut initialized = BTreeSet::new();
        for instr in &block.instructions {
            let (id, initializer) = match &instr.kind {
                I::Live(id, Some(expr)) => (*id, expr),
                I::End(id) => {
                    initialized.remove(id);
                    continue;
                }
                _ => continue,
            };
            let local = &function.locals[id];
            if !local.mutable
                && matches!(local.ty, Type::RawPtr { .. })
                && let E::Borrow {
                    raw: true, place, ..
                } = &initializer.kind
                && let E::Local(backing) = place.kind
                && initialized.contains(&backing)
                && place.ty.is_copy()
                && report
                    .proven_sites
                    .iter()
                    .any(|site| site.code == "HUE-M003" && site.span == initializer.span)
                && initializer.span.file == file
            {
                candidates.insert(
                    id,
                    AddressLocal {
                        binding: local.span,
                        initializer: initializer.span,
                        backing: function.locals[backing].span,
                        uses: 0,
                        conversions: false,
                    },
                );
            }
            initialized.insert(id);
        }
    }
    if candidates.is_empty() {
        return;
    }

    visit_function_expressions(function, &mut |expr, usage| {
        if let E::Local(id) = expr.kind {
            if usage == Use::Other {
                candidates.remove(&id);
            } else if let Some(local) = candidates.get_mut(&id) {
                local.uses += 1;
                local.conversions |= usage == Use::Conversion;
            }
        }
    });

    for (id, local) in candidates.into_iter().filter(|(_, local)| local.uses != 0) {
        let Type::RawPtr { mutable, inner } = &function.locals[id].ty else {
            unreachable!()
        };
        let borrow = if *mutable { "&mut" } else { "&" };
        let reference_type = Type::Ptr {
            mutable: *mutable,
            inner: inner.clone(),
        };
        let mut note =
            Diagnostic::error("HUE-L006", "Use a reference for this local", local.binding);
        note.known.push("The address comes from an initialized typed local with tracked alignment and lifetime.".into());
        note.reason.push("Every use accesses the same pointee. This binding has no address operations or raw-pointer escapes.".into());
        note.help.push(format!("Create a {borrow} borrow of the same place. Use `{reference_type}` for an explicit binding type."));
        if local.conversions {
            note.help.push("Use the reference directly or reborrow it where the code converts the raw address.".into());
        }
        note.related.push(Related {
            span: local.backing,
            message: "Backing storage initialized here".into(),
        });
        let edit = (!local.conversions)
            .then(|| reference_edit(check, &local))
            .flatten();
        warnings.push(Warning { note, edit });
    }
}

fn reference_parameters(check: &Check, warnings: &mut Vec<Warning>) {
    let mut candidates = BTreeMap::new();
    for function in &check.functions {
        let entry = &check.project.functions[function.id];
        let signature = &function.signature;
        if !entry.visibility.is_private()
            || entry.trait_allocation.is_some()
            || !check.project.is_entry_package(entry.module)
            || !strictly_verified(check, function.id)
            || !signature.ensures.is_empty()
        {
            continue;
        }
        let Some(parameter) = hue::verify::raw_read_parameter(signature) else {
            continue;
        };
        if !matches!(entry.function.params.get(parameter), Some(param) if matches!(param.ty.kind, TypeKind::RawPointer { .. }))
        {
            continue;
        }
        if !signature.requires.iter().all(|expr| {
            matches!(&expr.kind, E::MemoryPredicate(MemoryPredicate::Readable | MemoryPredicate::Initialized, args)
                if matches!(args.as_slice(), [address, count]
                    if matches!(address.kind, E::Local(id) if id == parameter) && matches!(count.kind, E::Int(1))))
        }) {
            continue;
        }
        let mut read = false;
        let mut exposes_address = false;
        let mut converts = false;
        visit_body_expressions(function, &mut |expr, usage| {
            if matches!(expr.kind, E::Local(id) if id == parameter) {
                exposes_address |= usage == Use::Other;
                read |= usage != Use::Other;
                converts |= usage == Use::Conversion;
            }
            exposes_address |= matches!(expr.kind, E::Old { parameter: id, .. } if id == parameter);
        });
        if read && !exposes_address {
            candidates.insert(function.id, (parameter, converts, 0));
        }
    }
    if candidates.is_empty() {
        return;
    }
    for function in &check.functions {
        let report = &check.reports[function.id];
        visit_function_expressions(function, &mut |expr, _| match expr.kind {
            E::FunctionRef(id) => {
                candidates.remove(&id);
            }
            E::Call(id, ..) => {
                let Some((_, _, calls)) = candidates.get_mut(&id) else {
                    return;
                };
                if strictly_verified(check, function.id)
                    && report
                        .reached_calls
                        .iter()
                        .any(|call| call.callee == id && call.span == expr.span)
                    && report
                        .proven_sites
                        .iter()
                        .any(|site| site.code == "HUE-M009" && site.span == expr.span)
                {
                    *calls += 1;
                } else {
                    candidates.remove(&id);
                }
            }
            _ => {}
        });
    }
    for (id, (parameter, converts, calls)) in candidates
        .into_iter()
        .filter(|(_, (_, _, calls))| *calls != 0)
    {
        let signature = &check.functions[id].signature;
        let declaration = &check.project.functions[id].function.params[parameter];
        let TypeKind::RawPointer { inner, .. } = &declaration.ty.kind else {
            unreachable!()
        };
        let Some(pointee) = check
            .sources
            .files
            .get(inner.span.file)
            .and_then(|file| file.text.get(inner.span.start..inner.span.end))
        else {
            continue;
        };
        let parameter = &signature.params[parameter];
        let mut note = Diagnostic::error(
            "HUE-L007",
            "Use a reference for this private parameter",
            parameter.span,
        );
        note.known.push(format!("Verified {calls} direct call(s). Each supplies a live, aligned, initialized pointee with read permission."));
        note.reason.push("The body only accesses the pointee. The address is never tested, retained, returned, or exposed through the signature as a function value.".into());
        note.help.push(format!("Declare `{}: &{pointee}` and pass verified references at the call sites. The reference type establishes the single-object read and initialization requirements.", parameter.name));
        if converts {
            note.help.push(format!(
                "Use `{}` directly where the body calls `{}.as_ref()`.",
                parameter.name, parameter.name
            ));
        }
        warnings.push(Warning { note, edit: None });
    }
}

fn strictly_verified(check: &Check, id: usize) -> bool {
    check.summaries[id].independently_verified()
}

fn reference_edit(check: &Check, local: &AddressLocal) -> Option<Edit> {
    let span = local.initializer;
    if span.file != local.binding.file {
        return None;
    }
    let text = &check.sources.files.get(span.file)?.text;
    let prefix = text.get(local.binding.start..span.start)?;
    let (tokens, errors) = lex(span.file, prefix);
    if !errors.is_empty()
        || !tokens.iter().map(|token| token.kind).eq([
            TokenKind::Let,
            TokenKind::Ident,
            TokenKind::Eq,
            TokenKind::Eof,
        ])
        || text.as_bytes().get(span.start) != Some(&b'^')
    {
        return None;
    }
    Some(Edit {
        span: Span::new(span.file, span.start, span.start + 1),
        replacement: "&",
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Use {
    Other,
    Deref,
    Conversion,
}

fn visit_function_expressions(function: &Function, visit: &mut impl FnMut(&Expr, Use)) {
    for expression in function
        .signature
        .requires
        .iter()
        .chain(&function.signature.ensures)
    {
        visit_expression(expression, false, visit);
    }
    visit_body_expressions(function, visit);
}

pub(super) fn visit_inline_c(function: &Function, mut visit: impl FnMut(usize, Span)) {
    visit_body_expressions(function, &mut |expr, _| {
        if let E::InlineC(block) = &expr.kind {
            visit(block.module, expr.span);
        }
    });
}

fn visit_body_expressions(function: &Function, visit: &mut impl FnMut(&Expr, Use)) {
    let mut walk = |expr| visit_expression(expr, false, visit);
    for block in &function.blocks {
        for instruction in &block.instructions {
            match &instruction.kind {
                I::Live(_, Some(expr))
                | I::Eval(expr)
                | I::Assert(expr)
                | I::AssertProof(expr)
                | I::Trust(expr, _)
                | I::UncheckedRead(_, expr, _)
                | I::Destroy(expr) => walk(expr),
                I::Store { place, value, .. } => {
                    walk(place);
                    walk(value);
                }
                I::ApplyContract {
                    arguments,
                    guarantees,
                    ..
                } => {
                    arguments.iter().chain(guarantees).for_each(&mut walk);
                }
                I::Live(_, None) | I::End(_) | I::AssertMethodCoverage(_) => {}
            }
        }
        if let Terminator::Branch { condition, .. } | Terminator::Return(condition) = &block.end {
            walk(condition);
        }
    }
}

fn visit_expression(expr: &Expr, exposing_address: bool, visit: &mut impl FnMut(&Expr, Use)) {
    visit(expr, Use::Other);
    match &expr.kind {
        E::Deref(value) | E::RawToRef { pointer: value, .. }
            if !exposing_address && matches!(value.kind, E::Local(_)) =>
        {
            let usage = if matches!(expr.kind, E::Deref(_)) {
                Use::Deref
            } else {
                Use::Conversion
            };
            visit(value, usage);
        }
        E::Borrow { place, raw, .. } => visit_expression(place, exposing_address || *raw, visit),
        E::Field(value, _)
        | E::RawIsNull(value)
        | E::RawToRef { pointer: value, .. }
        | E::Some(value)
        | E::Alloc(value)
        | E::Deref(value)
        | E::Neg(value)
        | E::IntCast(value)
        | E::EnumRetype(value)
        | E::Not(value)
        | E::Len(value)
        | E::DataCapacity(value)
        | E::DataPop(value)
        | E::DataClear(value)
        | E::Inner(value)
        | E::Shared(_, value)
        | E::Comptime(value)
        | E::Slice(value)
        | E::CopySlice(value)
        | E::StringFromBytes(value) => visit_expression(value, exposing_address, visit),
        E::RawInit {
            pointer: left,
            value: right,
        }
        | E::DataPush {
            array: left,
            item: right,
            ..
        }
        | E::FillArray(left,right)
        | E::Binary(_, left, right)
        | E::IntBits(_, left, right)
        | E::ArithmeticFits(_, left, right)
        | E::Index(left, right)
        | E::DataTruncate(left,right)
        | E::DataRemove(left,right)
        | E::Push(left, right)
        | E::TryPush(left, right)
        | E::PushWithinCapacity(left, right) => {
            visit_expression(left, exposing_address, visit);
            visit_expression(right, exposing_address, visit);
        }
        E::Subslice { base, start, end }
        | E::Quantified {
            predicate: base,
            start,
            end,
            ..
        } => {
            for operand in [base, start, end] {
                visit_expression(operand, exposing_address, visit);
            }
        }
        E::Array(values)
        | E::HeapArray(values)
        | E::DataArray(values)
        | E::Call(_, values, ..)
        | E::HashMap(_, values)
        | E::OwnedString(_, values)
        | E::Slots(_, values)
        | E::Simd(_, values)
        | E::MemoryPredicate(_, values) => {
            for value in values {
                visit_expression(value, exposing_address, visit);
            }
        }
        E::CallIndirect(target, args, _) => {
            for value in std::iter::once(target.as_ref()).chain(args) {
                visit_expression(value, exposing_address, visit);
            }
        }
        E::PackTraitRef { reference, .. } => visit_expression(reference, true, visit),
        E::PackTraitOwner { owner, .. }
        | E::PackTraitInline { value: owner, .. }
        | E::BorrowTraitInline(owner)
        | E::BorrowTraitOwner(owner)
        | E::TraitOwnerData(owner) => visit_expression(owner, true, visit),
        E::CallTrait { receiver, args, .. } => {
            for value in std::iter::once(receiver.as_ref()).chain(args) {
                visit_expression(value, exposing_address, visit);
            }
        }
        E::InlineC(block) => {
            for value in &block.arguments {
                visit_expression(value, true, visit);
            }
        }
        E::Record(fields)
        | E::Ghost {
            bindings: fields, ..
        } => {
            for (_, value) in fields {
                visit_expression(value, exposing_address, visit);
            }
            if let E::Ghost { condition, .. } = &expr.kind {
                visit_expression(condition, exposing_address, visit);
            }
        }
        E::Int(_)
        | E::Bool(_)
        | E::Char(_)
        | E::Text(_) | E::AssetBytes(_) | E::GpuKernelArtifact(_)
        | E::Unit
        | E::None
        | E::Local(_)
        | E::Static(_)
        | E::OldStatic(_)
        | E::Old { .. }
        | E::FunctionRef(_)
        | E::Error
        | E::ComptimeBlock(_) => {}
    }
}

fn removable_clause(check: &Check, at: Span, previous: Span, declaration: Span) -> Option<Span> {
    if at.file != previous.file
        || at.file != declaration.file
        || previous.end > at.start
        || at.start < declaration.start
        || at.end > declaration.end
    {
        return None;
    }
    let text = &check.sources.files.get(at.file)?.text;
    let separator = text.get(previous.end..at.start)?;
    let clause = text.get(at.start..at.end)?;
    if separator.trim() != "," || !text.get(at.end..)?.trim_start().starts_with([',', ']']) {
        return None;
    }
    if clause.contains("//") || clause.contains("/*") {
        return None;
    }
    Some(Span::new(
        at.file,
        previous.end + separator.find(',')?,
        at.end,
    ))
}

fn replace(path: &Path, expected: &str, text: &str) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.file_type().is_file() || metadata.permissions().readonly() {
        return Err(io::Error::other(
            "lint fixes require a writable regular source file",
        ));
    }
    let epoch = SystemTime::UNIX_EPOCH
        .elapsed()
        .unwrap_or_default()
        .as_nanos();
    let stage = path.with_file_name(format!(".hue-lint-{}-{epoch}.tmp", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&stage)?;
    let result = (|| {
        file.write_all(text.as_bytes())?;
        file.set_permissions(metadata.permissions())?;
        drop(file);
        if fs::read_to_string(path)? != expected {
            return Err(io::Error::other("source changed after checking"));
        }
        fs::rename(&stage, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(stage);
    }
    result
}
