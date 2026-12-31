use crate::{
    diag::Diagnostic,
    ir::{HandleBorrow, HandleEffect, Local, PermissionFrame, LentCallback, SpawnedPartition, Type, WritePath},
    resolve::Project,
    syntax::{Expr, ExprKind, PermissionClause, UnOp},
};

pub(super) fn lower_permissions(
    project: &Project,
    module: usize,
    params: &[Local],
    clause: &PermissionClause,
    foreign: bool,
    errors: &mut Vec<Diagnostic>,
) -> PermissionFrame {
    let mut frame = PermissionFrame {
        span: clause.span,
        reads: Vec::new(),
        writes: Vec::new(),
        static_reads: Vec::new(),
        static_writes: Vec::new(),
        allocates: false,
        deallocates: false,
        callbacks: Vec::new(),
        spawned_callbacks: Vec::new(),
        spawned_partitions: Vec::new(),
        lent_callbacks: Vec::new(),
        started_callbacks: Vec::new(),
        dispatched_callbacks: Vec::new(),
        handle: None,
        handle_borrows: Vec::new(),
        registry: None,
        queue_drain: None,
    };
    for entry in &clause.entries {
        let result = (|| {
            let (target, expr, access, counted_raw) = match &entry.kind {
                ExprKind::Path(path) if path.len() == 1 && path[0] == "Alloc" => {
                    frame.allocates = true;
                    return Ok(());
                }
                ExprKind::Path(path) if path.len() == 1 && path[0] == "Dealloc" => {
                    frame.deallocates = true;
                    return Ok(());
                }
                ExprKind::Call(callee, args, crate::syntax::AllocationEffect::Free) => {
                    let ExprKind::Path(path) = &callee.kind else {
                        return Err("A permission entry uses a built-in effect name.");
                    };
                    let [name] = path.as_slice() else {
                        return Err("A permission entry uses a built-in effect name.");
                    };
                    if matches!(name.as_str(), "RegistryCreate" | "RegistryStop") {
                        if !foreign { return Err("Registry lifecycle describes only a trusted C interface."); }
                        let [Expr { kind: ExprKind::Path(path), .. }] = args.as_slice() else {
                            return Err("Use RegistryCreate(stop) or RegistryStop(key).");
                        };
                        if frame.registry.is_some() { return Err("Declare one registry lifecycle action per function."); }
                        let action = if name == "RegistryCreate" {
                            let stop=project.lookup_function(module,path)
                                .map_err(|_|"Resolve the trusted registry stop function.")?;
                            crate::ir::RegistryEffect::Create { stop }
                        } else {
                            let [key]=path.as_slice() else { return Err("Name the u64 registry key parameter."); };
                            let parameter=params.iter().position(|p|p.name==*key)
                                .ok_or("Name the u64 registry key parameter.")?;
                            crate::ir::RegistryEffect::Stop { parameter }
                        };
                        frame.deallocates=true;
                        frame.registry=Some(action);
                        return Ok(());
                    }
                    if name == "QueueDrain" {
                        if !foreign { return Err("QueueDrain describes only a trusted C interface."); }
                        let [Expr { kind: ExprKind::Path(path), .. }] = args.as_slice() else {
                            return Err("Use QueueDrain(dispatch) with one exact scalar Dispatch function.");
                        };
                        if frame.queue_drain.is_some() { return Err("Declare one queue drain action per function."); }
                        let dispatch=project.lookup_function(module,path)
                            .map_err(|_|"Resolve the trusted scalar Dispatch function.")?;
                        frame.deallocates=true;
                        frame.queue_drain=Some(dispatch);
                        return Ok(());
                    }
                    if name == "Dispatch" {
                        if !foreign { return Err("Dispatch requires a trusted foreign interface."); }
                        let [Expr { kind: ExprKind::Path(path), .. }] = args.as_slice() else {
                            return Err("Use Dispatch(callback) with one scalar worker.");
                        };
                        let [callback] = path.as_slice() else {
                            return Err("Name the dispatched callback parameter.");
                        };
                        let index = params.iter().position(|param| {
                            &param.name == callback && (crate::ffi::c_thread_entry(&param.ty) || crate::ffi::copy_callback(&param.ty))
                        }).ok_or("Dispatch requires a scalar or self-contained copyable input without pointers or borrowed data.")?;
                        frame.dispatched_callbacks.push(index);
                        return Ok(());
                    }
                    if name == "Start" {
                        if !foreign {
                            return Err("Start describes a thread entry on a trusted C interface.");
                        }
                        let [
                            Expr {
                                kind: ExprKind::Path(path),
                                ..
                            },
                        ] = args.as_slice()
                        else {
                            return Err("Use Start(callback) with one callback parameter.");
                        };
                        let [callback] = path.as_slice() else {
                            return Err("Use Start(callback) with one callback parameter.");
                        };
                        let Some(index) = params.iter().position(|param| {
                            &param.name == callback && crate::ffi::c_thread_entry(&param.ty)
                        }) else {
                            return Err(
                                "Start requires an allocation-free callback with scalar inputs and a scalar or unit result.",
                            );
                        };
                        if frame.started_callbacks.contains(&index) {
                            return Err("A callback can appear in only one Start entry.");
                        }
                        frame.started_callbacks.push(index);
                        return Ok(());
                    }
                    if name == "Lend" {
                        if !foreign { return Err("Lend is a synchronous callback protocol on trusted foreign interfaces."); }
                        let [callback, environment] = args.as_slice() else {
                            return Err("Use Lend(callback, environment) with two named parameters.");
                        };
                        let parameter = |expr: &Expr| {
                            let ExprKind::Path(path) = &expr.kind else { return None; };
                            let [name] = path.as_slice() else { return None; };
                            params.iter().position(|param| &param.name == name)
                        };
                        let (Some(callback), Some(environment)) = (parameter(callback), parameter(environment)) else {
                            return Err("Use Lend(callback, environment) with two named parameters.");
                        };
                        if crate::ffi::c_lent_callback(&params[callback].ty) != Some(&params[environment].ty) {
                            return Err("Lend needs an allocation-free callback taking a C-layout shared or mutable object reference and matching mutable environment reference, with a scalar or unit result.");
                        }
                        if !frame.lent_callbacks.is_empty() {
                            return Err("Only one synchronous lending callback is permitted per foreign interface.");
                        }
                        frame.lent_callbacks.push(LentCallback { callback, environment });
                        return Ok(());
                    }
                    if matches!(name.as_str(), "Call" | "Spawn") {
                        if !foreign {
                            return Err(
                                "Call and Spawn describe callbacks on trusted C interfaces.",
                            );
                        }
                        let spawned = name == "Spawn";
                        if spawned && let [callback, slice] = args.as_slice() {
                            let parameter = |expr: &Expr| {
                                let ExprKind::Path(path) = &expr.kind else {
                                    return None;
                                };
                                let [name] = path.as_slice() else { return None };
                                params.iter().position(|param| &param.name == name)
                            };
                            let (Some(callback), Some(slice)) =
                                (parameter(callback), parameter(slice))
                            else {
                                return Err("Use Spawn(callback, slice) with two parameter names.");
                            };
                            let element = crate::ffi::c_partition_callback(&params[callback].ty);
                            if element.is_none()
                                || element != crate::ffi::c_slice_element(&params[slice].ty)
                                || !matches!(params[slice].ty, Type::Ptr { mutable: true, .. })
                            {
                                return Err(
                                    "Spawn(callback, slice) requires a mutable C-layout slice and an allocation-free callback taking a matching mutable element or chunk, optional scalar inputs, and returning unit.",
                                );
                            }
                            if frame
                                .spawned_partitions
                                .iter()
                                .any(|prior| prior.callback == callback || prior.slice == slice)
                            {
                                return Err(
                                    "Each partitioned callback and slice can appear in only one Spawn entry.",
                                );
                            }
                            frame
                                .spawned_partitions
                                .push(SpawnedPartition { callback, slice });
                            return Ok(());
                        }
                        let [
                            Expr {
                                kind: ExprKind::Path(path),
                                ..
                            },
                        ] = args.as_slice()
                        else {
                            return Err(
                                "Use Call(callback), Spawn(callback), or Spawn(callback, slice).",
                            );
                        };
                        let [name] = path.as_slice() else {
                            return Err("Call and Spawn take one callback parameter.");
                        };
                        let callback_type = if spawned {
                            crate::ffi::c_thread_entry
                        } else {
                            crate::ffi::c_scalar_callback
                        };
                        let Some(index) = params
                            .iter()
                            .position(|param| param.name == *name && callback_type(&param.ty))
                        else {
                            return Err(
                                "Call and Spawn require a scalar, allocation-free callback parameter.",
                            );
                        };
                        let (selected, other) = if spawned {
                            (&mut frame.spawned_callbacks, &frame.callbacks)
                        } else {
                            (&mut frame.callbacks, &frame.spawned_callbacks)
                        };
                        if other.contains(&index) {
                            return Err("A callback cannot have both Call and Spawn permissions.");
                        }
                        selected.push(index);
                        return Ok(());
                    }
                    if matches!(name.as_str(), "Acquire" | "BorrowHandle" | "Release" | "Loan" | "EndLoan") {
                        if !foreign && name != "BorrowHandle" {
                            return Err(
                                "Only BorrowHandle may appear on an ordinary Hue wrapper.",
                            );
                        }
                        let closer = |expr: &Expr| {
                            let ExprKind::Path(path) = &expr.kind else {
                                return Err("Name the trusted C closing function.");
                            };
                            project.lookup_function(module, path).map_err(
                                |_| "The trusted C closing function could not be resolved.",
                            )
                        };
                        let parameter = |expr: &Expr| {
                            let ExprKind::Path(path) = &expr.kind else {
                                return Err("Name the opaque C pointer parameter.");
                            };
                            let [name] = path.as_slice() else {
                                return Err("Name the opaque C pointer parameter.");
                            };
                            params
                                .iter()
                                .position(|param| {
                                    param.name == *name && crate::ffi::c_handle_type(&param.ty)
                                })
                                .ok_or("Name the opaque C pointer parameter.")
                        };
                        let action = match (name.as_str(), args.as_slice()) {
                            ("Loan", [target]) => HandleEffect::Loan { closer: closer(target)? },
                            ("EndLoan", [value]) => {
                                let ExprKind::Path(path) = &value.kind else { return Err("Name the scoped native loan parameter."); };
                                let [name] = path.as_slice() else { return Err("Name the scoped native loan parameter."); };
                                let parameter = params.iter().position(|p| p.name == *name && crate::ffi::c_scoped_loan(&p.ty).is_some()).ok_or("EndLoan needs a writable closed C-layout raw object pointer.")?;
                                HandleEffect::EndLoan { parameter }
                            },
                            ("Acquire", [target]) => HandleEffect::Acquire {
                                closer: closer(target)?,
                            },
                            ("BorrowHandle", [value, target]) => {
                                let parameter = parameter(value)?;
                                let closer = closer(target)?;
                                if frame
                                    .handle_borrows
                                    .iter()
                                    .any(|borrow| borrow.parameter == parameter)
                                {
                                    return Err(
                                        "Declare at most one BorrowHandle entry per parameter.",
                                    );
                                }
                                frame
                                    .handle_borrows
                                    .push(HandleBorrow { parameter, closer });
                                return Ok(());
                            }
                            ("Release", [value]) => {
                                let parameter = parameter(value)?;
                                frame.deallocates = true;
                                HandleEffect::Release { parameter }
                            }
                            _ => {
                                return Err(
                                    "Use Acquire(close), BorrowHandle(handle, close), or Release(handle).",
                                );
                            }
                        };
                        if frame.handle.is_some() {
                            return Err(
                                "Declare at most one Acquire or Release operation per call.",
                            );
                        }
                        frame.handle = Some(action);
                        return Ok(());
                    }
                    let (expr, counted_raw) = match args.as_slice() {
                        [expr] => (expr, false),
                        [expr, count] if matches!(count.kind, ExprKind::Int(1)) => (expr, true),
                        _ => {
                            return Err(
                                "Read and Write take a parameter-rooted place, or a whole raw object with count 1.",
                            );
                        }
                    };
                    match name.as_str() {
                        "Read" => (&mut frame.reads, expr, Access::Read, counted_raw),
                        "Write" => (&mut frame.writes, expr, Access::Write, counted_raw),
                        _ => return Err("This memory effect is not supported."),
                    }
                }
                _ => return Err("This memory effect is not supported."),
            };
            if !counted_raw
                && let ExprKind::Path(path) = &expr.kind
                && !matches!(path.as_slice(), [name] if params.iter().any(|param| param.name == *name))
                && let Some(id) = project.lookup_static(module, path)
            {
                if foreign {
                    return Err("Foreign effects cannot name Hue static storage.");
                }
                if matches!(access, Access::Write) {
                    if !project.statics[id].declaration.mutable {
                        return Err("Write requires mutable static storage.");
                    }
                    frame.static_writes.push(id);
                } else {
                    frame.static_reads.push(id);
                }
                return Ok(());
            }
            let mut projections = Vec::new();
            let (parameter, ty) = place(project, module, params, expr, &mut projections, access)?;
            if crate::ffi::c_handle_type(&params[parameter].ty) {
                return Err("Opaque C handles do not expose readable or writable Hue storage.");
            }
            if counted_raw
                && !(matches!(expr.kind, ExprKind::Path(_))
                    && matches!(params[parameter].ty, Type::RawPtr { .. })
                    && matches!(
                        ty,
                        Type::Int(_) | Type::Bool | Type::Char | Type::CFloat(_) | Type::Record(_)
                    ))
            {
                return Err(
                    "A counted effect requires a raw parameter to one scalar or record object.",
                );
            }
            target.push(WritePath {
                parameter,
                projections,
            });
            Ok(())
        })();
        if let Err(reason) = result {
            let mut diagnostic =
                Diagnostic::error("HUE-T041", "Invalid foreign effect entry", entry.span);
            diagnostic.reason.push(reason.into());
            diagnostic.help.push("Use `Read(parameter)`, `Write(parameter)`, `Write(raw, 1)`, a reference parameter's record field, `Alloc`, or `Dealloc`.".into());
            errors.push(diagnostic);
        }
    }
    frame.reads.sort_unstable();
    frame.reads.dedup();
    frame.writes.sort_unstable();
    frame.writes.dedup();
    frame.static_reads.sort_unstable();
    frame.static_reads.dedup();
    frame.static_writes.sort_unstable();
    frame.static_writes.dedup();
    frame.callbacks.sort_unstable();
    frame.callbacks.dedup();
    frame.spawned_callbacks.sort_unstable();
    frame.spawned_callbacks.dedup();
    frame.spawned_partitions.sort_unstable();
    frame
        .handle_borrows
        .sort_unstable_by_key(|borrow| borrow.parameter);
    frame
}

#[derive(Clone, Copy)]
enum Access {
    Read,
    Write,
}

fn place<'a>(
    project: &Project,
    module: usize,
    params: &'a [Local],
    expr: &Expr,
    projections: &mut Vec<usize>,
    access: Access,
) -> Result<(usize, &'a Type), &'static str> {
    // The legacy write-frame grammar requires an explicit dereference.
    let writable = !matches!(access, Access::Read);
    match &expr.kind {
        ExprKind::Unary(UnOp::Deref, operand) => parameter_place(params, operand, writable),
        ExprKind::Path(_) => parameter_place(params, expr, writable),
        ExprKind::Field(base, name, _) => {
            let (parameter, Type::Record(record)) =
                place(project, module, params, base, projections, access)?
            else {
                return Err("An effect field must belong to a record.");
            };
            let Some((id, field)) = record
                .fields
                .iter()
                .enumerate()
                .find(|(_, field)| &field.name == name)
            else {
                return Err("The record has no field with this name.");
            };
            if !project.visible(module, record.module, field.visibility) {
                return Err(field.visibility.denial());
            }
            projections.push(id);
            Ok((parameter, &field.ty))
        }
        _ => Err("Write-frame entries are parameter-rooted places or their record fields."),
    }
}

fn parameter_place<'a>(
    params: &'a [Local],
    expr: &Expr,
    writable: bool,
) -> Result<(usize, &'a Type), &'static str> {
    let ExprKind::Path(path) = &expr.kind else {
        return Err("The place must be rooted in an entry parameter.");
    };
    let [name] = path.as_slice() else {
        return Err("The place must be rooted in an entry parameter.");
    };
    let Some((parameter, param)) = params
        .iter()
        .enumerate()
        .find(|(_, param)| &param.name == name)
    else {
        return Err("This name is not a function parameter.");
    };
    match &param.ty {
        ty @ Type::TraitRef(_) if !writable => Ok((parameter, ty)),
        Type::Ptr { mutable, inner } | Type::RawPtr { mutable, inner } if !writable || *mutable => {
            Ok((parameter, inner))
        }
        _ if writable => Err("The parameter must be a writable reference or raw pointer."),
        _ => Err("The parameter must be a reference or raw pointer."),
    }
}
