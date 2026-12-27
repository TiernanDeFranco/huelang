//! Direct x64 lowering from verified Hue runtime IR to a native object.

use super::{
    ObjectCode, explicit_extern, ffi_export, function_symbol, has_effect,
    plan::{Program, static_symbol, trait_call_method, trait_table_symbol},
};
use crate::{
    diag::{Diagnostic, Span},
    ir::{
        Expr, ExprKind as E, Function, INLINE_TRAIT_PAYLOAD_BYTES, InstrKind as I, Int,
        ScalarStatic, Terminator, Type,
    },
    syntax::{AssignOp, BinOp},
};
use cranelift_codegen::{
    ir::{
        self, AbiParam, Block, InstBuilder, MemFlagsData, StackSlot, StackSlotData, StackSlotKind,
        TrapCode, Value,
        condcodes::{FloatCC, IntCC},
        immediates::{Ieee32, Ieee64},
        types,
    },
    isa,
    settings::{self, Configurable},
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Switch, Variable};
use cranelift_module::{DataDescription, DataId, FuncId, Linkage, Module, default_libcall_names};
use cranelift_object::{ObjectBuilder, ObjectModule};
use std::{
    collections::HashMap,
    fmt::Write,
    time::{Duration, Instant},
};
use target_lexicon::HOST;

mod data_stack;
mod growable;
mod hash_map;
mod layout;
mod owned_string;
mod range_copy;
mod shared_prefix;
#[cfg(test)]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
mod tests;
use layout::{Abi, AbiValue, Layout, layout, scalar};

fn unsupported(span: Span, detail: impl Into<String>) -> Diagnostic {
    let mut error = Diagnostic::error("HUE-N003", "Unsupported in the Cranelift backend", span);
    error.reason.push(detail.into());
    error
}

fn backend_error(span: Span, error: impl std::fmt::Display) -> Diagnostic {
    Diagnostic::error(
        "HUE-N004",
        format!("Cranelift code generation failed: {error}"),
        span,
    )
}

struct FunctionDecl {
    trust_checks: Vec<super::plan::TrustCheck>,
    id: FuncId,
    abi: Abi,
    prefix_stride: Option<u32>,
}

pub(super) fn emit(
    program: &Program<'_>,
    release: bool,
    dump_ir: bool,
) -> Result<ObjectCode, Diagnostic> {
    if !cfg!(all(
        target_arch = "x86_64",
        any(windows, target_os = "linux")
    )) {
        return Err(unsupported(
            program.root,
            "direct native objects currently require x86-64 Windows or Linux",
        ));
    }
    let start = Instant::now();
    let mut flags = settings::builder();
    flags
        .set("opt_level", if release { "speed" } else { "none" })
        .map_err(|e| backend_error(program.root, e))?;
    flags
        .set("enable_probestack", "true")
        .map_err(|e| backend_error(program.root, e))?;
    flags
        .set("probestack_strategy", "inline")
        .map_err(|e| backend_error(program.root, e))?;
    // The Linux CRT driver may produce a PIE. No alias assumptions are needed.
    flags
        .set("is_pic", "true")
        .map_err(|e| backend_error(program.root, e))?;
    let isa = isa::lookup(HOST)
        .map_err(|e| backend_error(program.root, e))?
        .finish(settings::Flags::new(flags))
        .map_err(|e| backend_error(program.root, e))?;
    let builder = ObjectBuilder::new(isa, "hue", default_libcall_names())
        .map_err(|e| backend_error(program.root, e))?;
    let mut module = ObjectModule::new(builder);
    let mut statics = HashMap::with_capacity(program.statics.len());
    for definition in program.statics.values() {
        let span = definition.span;
        let layout = layout(&definition.ty, span)?;
        let value = match (&definition.initial, &definition.ty) {
            (ScalarStatic::Int(value), Type::Int(_)) => *value as u64,
            (ScalarStatic::Bool(value), Type::Bool) => u64::from(*value),
            (ScalarStatic::Char(value), Type::Char) => u64::from(*value as u32),
            _ => {
                return Err(unsupported(
                    span,
                    "static initializer has no native scalar representation",
                ));
            }
        };
        let id = module
            .declare_data(
                &static_symbol(definition.id),
                Linkage::Local,
                definition.mutable,
                false,
            )
            .map_err(|error| backend_error(span, error))?;
        let mut contents = DataDescription::new();
        contents.set_align(u64::from(layout.align));
        if definition.mutable && value == 0 {
            contents.define_zeroinit(layout.size as usize);
        } else {
            contents.define(value.to_le_bytes()[..layout.size as usize].into());
        }
        module
            .define_data(id, &contents)
            .map_err(|error| backend_error(span, error))?;
        statics.insert(definition.id, id);
    }
    let prefixes = shared_prefix::candidates(program, release);
    let shared = if prefixes.is_empty() {
        None
    } else {
        Some(shared_prefix::declare(&mut module, program.root)?)
    };
    let mut functions = HashMap::with_capacity(program.functions.len());
    for function in &program.functions {
        let external = explicit_extern(&function.signature);
        let signature = &function.signature;
        let abi = Abi::new(
            &module,
            signature.params.iter().map(|parameter| &parameter.ty),
            &signature.ret,
            external || signature.ffi.is_some(),
            signature.declaration,
        )?;
        let linkage = if external {
            Linkage::Import
        } else if ffi_export(signature) || program.slot_providers.contains(&function.id) {
            Linkage::Export
        } else {
            Linkage::Local
        };
        let name = function_symbol(function);
        let prefix_stride = prefixes.get(&function.id).copied();
        let id = if prefix_stride.is_some() {
            shared.as_ref().expect("shared prefix declaration").0
        } else {
            module
                .declare_function(&name, linkage, &abi.signature)
                .map_err(|e| backend_error(signature.declaration, e))?
        };
        functions.insert(
            function.id,
            FunctionDecl {
                trust_checks: program
                    .trust_checks
                    .get(&function.id)
                    .cloned()
                    .unwrap_or_default(),
                id,
                abi,
                prefix_stride,
            },
        );
    }
    let mut trait_tables = HashMap::with_capacity(program.trait_tables.len());
    for (methods, &(table, span)) in &program.trait_tables {
        let mut contents = DataDescription::new();
        contents.set_align(8);
        contents.define(vec![0u8; methods.len().max(1) * 8].into_boxed_slice());
        for (slot, target) in methods.iter().enumerate() {
            let offset = trait_slot_offset(slot, span)?;
            let reference = module.declare_func_in_data(functions[target].id, &mut contents);
            contents.write_function_addr(offset as u32, reference);
        }
        let id = module
            .declare_data(&trait_table_symbol(table), Linkage::Local, false, false)
            .map_err(|error| backend_error(span, error))?;
        module
            .define_data(id, &contents)
            .map_err(|error| backend_error(span, error))?;
        trait_tables.insert(methods.clone(), id);
    }
    let mut lower = start.elapsed();
    let mut codegen = Duration::ZERO;
    let mut dump = dump_ir.then(String::new);
    let mut builder_context = FunctionBuilderContext::new();
    let mut context = module.make_context();
    let mut string_literals = HashMap::new();
    let mut utf8_table = None;
    if let Some((id, signature)) = shared {
        let start = Instant::now();
        shared_prefix::lower(
            &module,
            &mut context.func,
            &mut builder_context,
            id,
            signature,
        );
        if let Some(dump) = &mut dump {
            writeln!(dump, "; hue_copy_prefix_shared\n{}", context.func.display()).unwrap();
        }
        lower += start.elapsed();
        let start = Instant::now();
        module
            .define_function(id, &mut context)
            .map_err(|e| backend_error(program.root, e))?;
        codegen += start.elapsed();
        module.clear_context(&mut context);
    }
    for function in &program.functions {
        if explicit_extern(&function.signature) || prefixes.contains_key(&function.id) {
            continue;
        }
        let declaration = &functions[&function.id];
        let span = function.signature.declaration;
        let start = Instant::now();
        context.func.signature = declaration.abi.signature.clone();
        context.func.name = ir::UserFuncName::user(0, declaration.id.as_u32());
        let mut builder = FunctionBuilder::new(&mut context.func, &mut builder_context);
        let mut body = Body {
            builder: &mut builder,
            module: &mut module,
            functions: &functions,
            statics: &statics,
            trait_tables: &trait_tables,
            string_literals: &mut string_literals,
            utf8_table: &mut utf8_table,
            storage: Vec::new(),
            data_regions: HashMap::new(),
            allocator: crate::ir::AllocatorMode::Heap,
            slot_layout: program.slot_layout(),
            instrument_trust: program.instrument_trust,
        };
        if let Some(simd) = program
            .strict_simd_add(function)
            .map_err(|diagnostic| *diagnostic)?
        {
            lower_strict_simd_add(&mut builder, simd, span).map_err(|diagnostic| *diagnostic)?;
        } else if release && range_copy::eligible(program, function) {
            range_copy::lower(&mut builder, &module);
        } else {
            body.function(function, &declaration.abi)?;
        }
        builder.finalize(module.target_config());
        if let Some(dump) = &mut dump {
            writeln!(
                dump,
                "; {} ({})\n{}",
                function.signature.name,
                function_symbol(function),
                context.func.display()
            )
            .unwrap();
        }
        lower += start.elapsed();
        let start = Instant::now();
        module
            .define_function(declaration.id, &mut context)
            .map_err(|e| backend_error(span, e))?;
        codegen += start.elapsed();
        module.clear_context(&mut context);
    }
    if let Some(entry) = program.entry {
        let start = Instant::now();
        let mut signature = module.make_signature();
        signature.returns.push(AbiParam::new(types::I32));
        let main = module
            .declare_function("main", Linkage::Export, &signature)
            .map_err(|e| backend_error(program.root, e))?;
        context.func.signature = signature;
        context.func.name = ir::UserFuncName::user(0, main.as_u32());
        let entry = module.declare_func_in_func(functions[&entry].id, &mut context.func);
        {
            let mut builder = FunctionBuilder::new(&mut context.func, &mut builder_context);
            let first = builder.create_block();
            builder.switch_to_block(first);
            builder.seal_block(first);
            let call = builder.ins().call(entry, &[]);
            let code = builder
                .inst_results(call)
                .first()
                .copied()
                .unwrap_or_else(|| builder.ins().iconst(types::I32, 0));
            builder.ins().return_(&[code]);
            builder.finalize(module.target_config());
        }
        if let Some(dump) = &mut dump {
            writeln!(dump, "; main\n{}", context.func.display()).unwrap();
        }
        lower += start.elapsed();
        let start = Instant::now();
        module
            .define_function(main, &mut context)
            .map_err(|e| backend_error(program.root, e))?;
        codegen += start.elapsed();
    }
    let start = Instant::now();
    let bytes = module
        .finish()
        .emit()
        .map_err(|e| backend_error(program.root, e))?;
    Ok(ObjectCode {
        cache_hit: false,
        bytes,
        ir: dump,
        lower_ms: lower.as_secs_f64() * 1000.0,
        codegen_ms: codegen.as_secs_f64() * 1000.0,
        object_ms: start.elapsed().as_secs_f64() * 1000.0,
    })
}

#[derive(Clone, Copy)]
enum NativeValue {
    Unit,
    Scalar(Value),
    Pair(Value, Value),
    HeapArray([Value; 3]),
    Aggregate(Value),
}

fn trait_slot_offset(slot: usize, span: Span) -> Result<i32, Diagnostic> {
    i32::try_from(slot)
        .ok()
        .and_then(|slot| slot.checked_mul(8))
        .ok_or_else(|| unsupported(span, "trait witness exceeds the native table size limit"))
}

impl NativeValue {
    fn scalar(self, span: Span) -> Result<Value, Diagnostic> {
        match self {
            Self::Scalar(value) => Ok(value),
            _ => Err(unsupported(span, "operation requires a native scalar")),
        }
    }

    fn address(self, span: Span) -> Result<Value, Diagnostic> {
        match self {
            Self::Aggregate(address) => Ok(address),
            _ => Err(unsupported(
                span,
                "operation requires native aggregate storage",
            )),
        }
    }
}

fn lower_strict_simd_add(
    builder: &mut FunctionBuilder<'_>,
    simd: crate::resolve::SimdAdd,
    span: Span,
) -> Result<(), Box<Diagnostic>> {
    use crate::resolve::SimdAdd;
    let entry = builder.create_block();
    builder.append_block_params_for_function_params(entry);
    builder.switch_to_block(entry);
    builder.seal_block(entry);
    let (a, b, out, len) = match (simd, builder.block_params(entry)) {
        (SimdAdd::Array(extent), &[a, b, out]) => (
            a,
            b,
            out,
            builder.ins().iconst(types::I64, i64::from(extent)),
        ),
        (SimdAdd::Slices, &[a, _, b, _, out, len]) => (a, b, out, len),
        (SimdAdd::InPlaceSlice, &[src, _, out, len]) => (out, src, out, len),
        _ => return Err(unsupported(span, "invalid native ABI for #simd").into()),
    };
    let mask = builder.ins().iconst(types::I64, -4);
    let packed = builder.ins().band(len, mask);
    let mut index = builder.ins().iconst(types::I64, 0);
    for (end, step, lane_type) in [(packed, 4, types::F32X4), (len, 1, types::F32)] {
        let head = builder.create_block();
        let body = builder.create_block();
        let done = builder.create_block();
        let i = builder.append_block_param(head, types::I64);
        builder.ins().jump(head, &[index.into()]);
        builder.switch_to_block(head);
        let active = builder.ins().icmp(IntCC::UnsignedLessThan, i, end);
        builder.ins().brif(active, body, &[], done, &[]);
        builder.switch_to_block(body);
        builder.seal_block(body);
        let byte_index = builder.ins().ishl_imm_u(i, 2);
        let a_addr = builder.ins().iadd(a, byte_index);
        let b_addr = builder.ins().iadd(b, byte_index);
        let output = if a == out {
            a_addr
        } else {
            builder.ins().iadd(out, byte_index)
        };
        let flags = MemFlagsData::new();
        let left = builder.ins().load(lane_type, flags, a_addr, 0);
        let right = builder.ins().load(lane_type, flags, b_addr, 0);
        let sum = builder.ins().fadd(left, right);
        builder.ins().store(flags, sum, output, 0);
        let next = builder.ins().iadd_imm_u(i, step);
        builder.ins().jump(head, &[next.into()]);
        builder.seal_block(head);
        builder.switch_to_block(done);
        builder.seal_block(done);
        index = i;
    }
    builder.ins().return_(&[]);
    Ok(())
}

#[derive(Clone, Copy)]
enum Storage {
    Unit,
    Scalar(Variable),
    Pair(Variable, Variable),
    HeapArray([Variable; 3]),
    Stack(StackSlot),
    Incoming(Value),
}

#[derive(Clone, Copy)]
enum Place {
    Local(usize),
    Address(Value),
}

struct Body<'a, 'f> {
    builder: &'a mut FunctionBuilder<'f>,
    module: &'a mut ObjectModule,
    functions: &'a HashMap<usize, FunctionDecl>,
    statics: &'a HashMap<usize, DataId>,
    trait_tables: &'a HashMap<Vec<usize>, DataId>,
    string_literals: &'a mut HashMap<String, DataId>,
    utf8_table: &'a mut Option<DataId>,
    storage: Vec<Storage>,
    data_regions: HashMap<usize, DataId>,
    allocator: crate::ir::AllocatorMode,
    slot_layout: Option<super::plan::SlotLayout<'a>>,
    instrument_trust: bool,
}

impl Body<'_, '_> {
    fn function(&mut self, function: &Function, abi: &Abi) -> Result<(), Diagnostic> {
        let addressed = layout::addressed_locals(function);
        for (id, local) in function.locals.iter().enumerate() {
            if matches!(abi.params.get(id), Some(AbiValue::Indirect(_))) {
                // Replaced by the caller's private by-value copy in the entry block.
                self.storage.push(Storage::Unit);
            } else {
                self.local_storage(&local.ty, addressed[id], local.span)?;
            }
        }
        let entry = self.builder.create_block();
        let blocks: Vec<_> = function
            .blocks
            .iter()
            .map(|_| self.builder.create_block())
            .collect();
        self.builder.append_block_params_for_function_params(entry);
        self.builder.switch_to_block(entry);
        self.builder.seal_block(entry);
        let args = self.builder.block_params(entry).to_vec();
        let (return_address, mut args) = if matches!(abi.result, AbiValue::Indirect(_)) {
            (Some(args[0]), &args[1..])
        } else {
            (None, args.as_slice())
        };
        for (id, (param, repr)) in function
            .signature
            .params
            .iter()
            .zip(&abi.params)
            .enumerate()
        {
            let value = match *repr {
                AbiValue::Unit => NativeValue::Unit,
                AbiValue::Scalar(_) => {
                    let (first, rest) = args.split_first().unwrap();
                    args = rest;
                    NativeValue::Scalar(*first)
                }
                AbiValue::Pair => {
                    let [data, len] = args[..2] else {
                        unreachable!()
                    };
                    args = &args[2..];
                    NativeValue::Pair(data, len)
                }
                AbiValue::Indirect(_) => {
                    let (first, rest) = args.split_first().unwrap();
                    args = rest;
                    self.storage[id] = Storage::Incoming(*first);
                    continue;
                }
                AbiValue::Packed(layout, register) => {
                    let (first, rest) = args.split_first().unwrap();
                    args = rest;
                    let address = self.address(Place::Local(id), param.span)?;
                    self.unpack(address, *first, layout, register);
                    continue;
                }
            };
            self.write(Place::Local(id), &param.ty, value, param.span)?;
        }
        for (id, local) in function
            .locals
            .iter()
            .enumerate()
            .skip(function.signature.params.len())
        {
            if local.ty.needs_drop() {
                self.clear_owner(Place::Local(id), &local.ty, local.span)?;
            }
        }
        self.builder.ins().jump(blocks[0], &[]);
        let mut pending = vec![0];
        let mut emitted = vec![false; blocks.len()];
        while let Some(id) = pending.pop() {
            if std::mem::replace(&mut emitted[id], true) {
                continue;
            }
            self.builder.switch_to_block(blocks[id]);
            let block = &function.blocks[id];
            self.allocator = block.allocator;
            for instruction in &block.instructions {
                self.instruction(&instruction.kind, function, instruction.span)?;
            }
            match &block.end {
                Terminator::Goto(next) => {
                    self.builder.ins().jump(blocks[*next], &[]);
                    pending.push(*next);
                }
                Terminator::Branch { condition, yes, no } => {
                    let value = self.scalar_value(condition)?;
                    self.builder
                        .ins()
                        .brif(value, blocks[*yes], &[], blocks[*no], &[]);
                    pending.extend([*no, *yes]);
                }
                Terminator::Return(expr) => {
                    let value = self.value(expr)?;
                    match (value, return_address) {
                        (NativeValue::Unit, None) => {
                            self.builder.ins().return_(&[]);
                        }
                        (NativeValue::Scalar(value), None) => {
                            self.builder.ins().return_(&[value]);
                        }
                        (NativeValue::Pair(data, len), None) => {
                            self.builder.ins().return_(&[data, len]);
                        }
                        (NativeValue::Aggregate(source), Some(dest)) => {
                            self.copy(dest, source, layout(&expr.ty, expr.span)?, false);
                            if abi.returns_address() {
                                self.builder.ins().return_(&[dest]);
                            } else {
                                self.builder.ins().return_(&[]);
                            }
                        }
                        (NativeValue::Aggregate(source), None)
                            if let AbiValue::Packed(layout, register) = abi.result =>
                        {
                            let packed = self.pack(source, layout, register);
                            self.builder.ins().return_(&[packed]);
                        }
                        _ => {
                            return Err(unsupported(
                                expr.span,
                                "return value has an incompatible native representation",
                            ));
                        }
                    }
                }
                Terminator::Unreachable | Terminator::RequirementFailed => {
                    self.builder.ins().trap(TrapCode::unwrap_user(1));
                }
            }
        }
        self.builder.seal_all_blocks();
        Ok(())
    }

    fn instruction(
        &mut self,
        instr: &I,
        function: &Function,
        span: Span,
    ) -> Result<(), Diagnostic> {
        match instr {
            I::Live(id, Some(value)) => {
                let result = if let E::DataArray(elements) = &value.kind {
                    self.initialize_data_array(function.id, *id, &value.ty, elements, value.span)?
                } else {
                    self.value(value)?
                };
                self.write(Place::Local(*id), &function.locals[*id].ty, result, span)?;
            }
            I::Eval(expr) => {
                let value = self.value(expr)?;
                if expr.ty.needs_drop() {
                    self.drop_owned_value(value, &expr.ty, span)?;
                }
            }
            I::Store { place, value, op } => {
                let destination = self.place(place)?;
                if place.ty.needs_drop() && !place.owner_refill(*op, value) {
                    return Err(unsupported(span, "assignment to an owning value"));
                }
                let old = if *op == AssignOp::Set {
                    None
                } else {
                    Some(
                        self.read(destination, &place.ty, place.span)?
                            .scalar(place.span)?,
                    )
                };
                let result = self.value(value)?;
                let result = if let Some(old) = old {
                    let op = match op {
                        AssignOp::Set => unreachable!(),
                        AssignOp::Add => BinOp::Add,
                        AssignOp::Sub => BinOp::Sub,
                        AssignOp::Mul => BinOp::Mul,
                        AssignOp::Div => BinOp::Div,
                        AssignOp::Rem => BinOp::Rem,
                    };
                    NativeValue::Scalar(self.scalar_binary(
                        op,
                        old,
                        result.scalar(value.span)?,
                        &place.ty,
                        span,
                    )?)
                } else {
                    result
                };
                self.write(destination, &place.ty, result, span)?;
            }
            I::End(id) if function.locals[*id].ty.needs_drop() => {
                let local = &function.locals[*id];
                let place = Place::Local(*id);
                let value = self.read(place, &local.ty, span)?;
                self.drop_owned_value(value, &local.ty, span)?;
                self.clear_owner(place, &local.ty, span)?;
            }
            I::Live(_, None)
            | I::End(_)
            | I::Assert(_)
            | I::AssertProof(_)
            | I::AssertMethodCoverage(_)
            | I::ApplyContract { .. } => {}
            I::Trust(condition, _) if self.instrument_trust => {
                let condition = self.scalar_value(condition)?;
                self.builder
                    .ins()
                    .trapz(condition, TrapCode::unwrap_user(3));
            }
            I::Trust(_, _) => {}
            I::UncheckedRead(..) => unreachable!("native planning lowers unchecked reads"),
            I::Destroy(expr) => {
                let value = self.value(expr)?;
                self.drop_owned_value(value, &expr.ty, span)?;
            }
        }
        Ok(())
    }

    fn clear_owner(&mut self, place: Place, ty: &Type, span: Span) -> Result<(), Diagnostic> {
        if let Type::Record(record) = ty {
            let base = self.address(place, span)?;
            for (index, field) in record.fields.iter().enumerate() {
                if field.ty.needs_drop() {
                    let offset = layout::field_offset(ty, index, span)?;
                    let address = self.offset(base, offset);
                    self.clear_owner(Place::Address(address), &field.ty, span)?;
                }
            }
            return Ok(());
        }
        if super::tagged_owner(ty) {
            let address = self.address(place, span)?;
            let absent = self.builder.ins().iconst(types::I8, 0);
            self.store(absent, address, 0);
            return Ok(());
        }
        let null = self.builder.ins().iconst(types::I64, 0);
        if matches!(ty, Type::OwnedString | Type::HashMap(_)) {
            let address = self.address(place, span)?;
            for offset in (0..layout(ty, span)?.size).step_by(8) {
                self.store(null, address, offset as i32);
            }
            return Ok(());
        }
        let empty = match ty {
            Type::TraitOwner(_) => NativeValue::Pair(null, null),
            Type::HeapArray(_) => NativeValue::HeapArray([null; 3]),
            _ => NativeValue::Scalar(null),
        };
        self.write(place, ty, empty, span)
    }

    fn drop_owned_value(
        &mut self,
        value: NativeValue,
        ty: &Type,
        span: Span,
    ) -> Result<(), Diagnostic> {
        let pointer = match (ty, value) {
            (Type::Option(payload), NativeValue::Aggregate(address)) if super::tagged_owner(ty) => {
                let present = self.load(types::I8, address, 0);
                let release = self.builder.create_block();
                let done = self.builder.create_block();
                self.builder.ins().brif(present, release, &[], done, &[]);
                self.builder.switch_to_block(release);
                self.builder.seal_block(release);
                let data = self.offset(address, layout::payload_offset(payload, span)?);
                let value = self.read(Place::Address(data), payload, span)?;
                self.drop_owned_value(value, payload, span)?;
                self.builder.ins().jump(done, &[]);
                self.builder.switch_to_block(done);
                self.builder.seal_block(done);
                return Ok(());
            }
            (Type::Record(record), NativeValue::Aggregate(base)) => {
                for (index, field) in record.fields.iter().enumerate().rev() {
                    if field.ty.needs_drop() {
                        let offset = layout::field_offset(ty, index, span)?;
                        let address = self.offset(base, offset);
                        let value = self.read(Place::Address(address), &field.ty, span)?;
                        self.drop_owned_value(value, &field.ty, span)?;
                    }
                }
                return Ok(());
            }
            (Type::OwnedString, NativeValue::Aggregate(address)) => {
                self.load(types::I64, address, 0)
            }
            (Type::HashMap(_), NativeValue::Aggregate(address)) => {
                return self.hash_map_drop(address, span);
            }
            (Type::TraitOwner(_), NativeValue::Pair(data, _)) => data,
            (Type::HeapArray(item), NativeValue::HeapArray([data, len, _])) => {
                self.drop_elements(item, data, len, span)?;
                data
            }
            _ => value.scalar(span)?,
        };
        self.drop_owner(pointer, span)
    }

    fn heap_call(
        &mut self,
        allocation: bool,
        argument: Value,
        allocation_layout: Option<(&Type, u32)>,
        span: Span,
    ) -> Result<ir::Inst, Diagnostic> {
        let mut signature = self.module.make_signature();
        signature.params.push(AbiParam::new(types::I64));
        let symbol = if allocation {
            if self.slot_layout.is_some() {
                signature.params.extend([AbiParam::new(types::I64); 3]);
            }
            signature.returns.push(AbiParam::new(types::I64));
            if self.slot_layout.is_some() {
                "hue_c_slot_alloc"
            } else {
                "malloc"
            }
        } else if self.slot_layout.is_some() {
            "hue_c_slot_release"
        } else {
            "free"
        };
        let id = self
            .module
            .declare_function(symbol, Linkage::Import, &signature)
            .map_err(|error| backend_error(span, error))?;
        let callee = self.module.declare_func_in_func(id, self.builder.func);
        let instruction =
            if let (Some(slots), Some((ty, alignment))) = (self.slot_layout, allocation_layout) {
                let crate::ir::AllocatorMode::SlotProvider(provider) = self.allocator else {
                    return Err(unsupported(
                        span,
                        "custom allocation needs a selected slot pool",
                    ));
                };
                let provider = self.builder.ins().iconst(types::I64, provider as i64);
                let kind = self
                    .builder
                    .ins()
                    .iconst(types::I64, slots.payload(ty, span)? as i64);
                let alignment = self.builder.ins().iconst(types::I64, i64::from(alignment));
                self.builder
                    .ins()
                    .call(callee, &[provider, kind, argument, alignment])
            } else {
                self.builder.ins().call(callee, &[argument])
            };
        Ok(instruction)
    }

    fn drop_owner(&mut self, pointer: Value, span: Span) -> Result<(), Diagnostic> {
        let release = self.builder.create_block();
        let join = self.builder.create_block();
        let live = self.builder.ins().icmp_imm_u(IntCC::NotEqual, pointer, 0);
        self.builder.ins().brif(live, release, &[], join, &[]);
        self.builder.switch_to_block(release);
        self.builder.seal_block(release);
        self.heap_call(false, pointer, None, span)?;
        self.builder.ins().jump(join, &[]);
        self.builder.switch_to_block(join);
        self.builder.seal_block(join);
        Ok(())
    }

    fn try_alloc(&mut self, initializer: &Expr, span: Span) -> Result<Value, Diagnostic> {
        let value = self.value(initializer)?;
        if self.allocator == crate::ir::AllocatorMode::Refuse {
            return Ok(self.builder.ins().iconst(types::I64, 0));
        }
        let storage = layout(&initializer.ty, span)?;
        let bytes = self
            .builder
            .ins()
            .iconst(types::I64, i64::from(storage.size));
        let allocation =
            self.heap_call(true, bytes, Some((&initializer.ty, storage.align)), span)?;
        let pointer = self.builder.inst_results(allocation)[0];
        let initialize = self.builder.create_block();
        let join = self.builder.create_block();
        let present = self.builder.ins().icmp_imm_u(IntCC::NotEqual, pointer, 0);
        self.builder.ins().brif(present, initialize, &[], join, &[]);
        self.builder.switch_to_block(initialize);
        self.builder.seal_block(initialize);
        self.write(Place::Address(pointer), &initializer.ty, value, span)?;
        self.builder.ins().jump(join, &[]);
        self.builder.switch_to_block(join);
        self.builder.seal_block(join);
        Ok(pointer)
    }

    fn local_storage(
        &mut self,
        ty: &Type,
        addressed: bool,
        span: Span,
    ) -> Result<Place, Diagnostic> {
        let storage = if addressed {
            Storage::Stack(self.stack_slot(layout(ty, span)?))
        } else if *ty == Type::Unit {
            Storage::Unit
        } else if let Some(ty) = scalar(ty) {
            Storage::Scalar(self.builder.declare_var(ty))
        } else if layout::is_pair(ty) {
            Storage::Pair(
                self.builder.declare_var(types::I64),
                self.builder.declare_var(types::I64),
            )
        } else if matches!(ty, Type::HeapArray(_)) {
            Storage::HeapArray([(); 3].map(|()| self.builder.declare_var(types::I64)))
        } else {
            Storage::Stack(self.stack_slot(layout(ty, span)?))
        };
        let place = Place::Local(self.storage.len());
        self.storage.push(storage);
        Ok(place)
    }

    fn stack_slot(&mut self, layout: Layout) -> StackSlot {
        self.builder.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            layout.size,
            layout.align.trailing_zeros() as u8,
        ))
    }

    fn stack_address(&mut self, slot: StackSlot) -> Value {
        self.builder.ins().stack_addr(types::I64, slot, 0)
    }

    fn temporary(&mut self, layout: Layout) -> Value {
        let slot = self.stack_slot(layout);
        self.stack_address(slot)
    }

    fn address(&mut self, place: Place, span: Span) -> Result<Value, Diagnostic> {
        match place {
            Place::Address(value) => Ok(value),
            Place::Local(id) => match self.storage[id] {
                Storage::Stack(slot) => Ok(self.stack_address(slot)),
                Storage::Incoming(value) => Ok(value),
                _ => Err(unsupported(
                    span,
                    "reference to a local without addressable storage",
                )),
            },
        }
    }

    fn place(&mut self, expr: &Expr) -> Result<Place, Diagnostic> {
        match &expr.kind {
            E::Local(id) => Ok(Place::Local(*id)),
            E::Static(definition) => {
                let symbol = self
                    .module
                    .declare_data_in_func(self.statics[&definition.id], self.builder.func);
                Ok(Place::Address(
                    self.builder.ins().symbol_value(types::I64, symbol),
                ))
            }
            E::Deref(owner) if owner.ty.boxed_payload().is_some() => {
                let binding = self.place(owner)?;
                let pointer = self
                    .read(binding, &owner.ty, owner.span)?
                    .scalar(owner.span)?;
                Ok(Place::Address(pointer))
            }
            E::Deref(pointer) if !layout::is_slice(&pointer.ty) => {
                Ok(Place::Address(self.scalar_value(pointer)?))
            }
            E::Field(base, field) => {
                let parent = self.place(base)?;
                let address = self.address(parent, base.span)?;
                let offset = layout::field_offset(&base.ty, *field, expr.span)?;
                Ok(Place::Address(self.offset(address, offset)))
            }
            E::Index(base, index) => {
                let address = self.array_data(base)?;
                let index = self.scalar_value(index)?;
                let element = layout(&expr.ty, expr.span)?;
                Ok(Place::Address(
                    self.element_address(address, index, element),
                ))
            }
            _ => Err(unsupported(
                expr.span,
                "value has no supported native address",
            )),
        }
    }

    fn read(&mut self, place: Place, ty: &Type, span: Span) -> Result<NativeValue, Diagnostic> {
        if let Place::Local(id) = place {
            match self.storage[id] {
                Storage::Unit => return Ok(NativeValue::Unit),
                Storage::Scalar(var) => return Ok(NativeValue::Scalar(self.builder.use_var(var))),
                Storage::Pair(data, len) => {
                    return Ok(NativeValue::Pair(
                        self.builder.use_var(data),
                        self.builder.use_var(len),
                    ));
                }
                Storage::HeapArray(fields) => {
                    return Ok(NativeValue::HeapArray(
                        fields.map(|field| self.builder.use_var(field)),
                    ));
                }
                Storage::Stack(_) | Storage::Incoming(_) => {}
            }
        }
        let address = self.address(place, span)?;
        if *ty == Type::Unit {
            Ok(NativeValue::Unit)
        } else if let Some(ty) = scalar(ty) {
            Ok(NativeValue::Scalar(self.load(ty, address, 0)))
        } else if layout::is_pair(ty) {
            Ok(NativeValue::Pair(
                self.load(types::I64, address, 0),
                self.load(types::I64, address, 8),
            ))
        } else if matches!(ty, Type::HeapArray(_)) {
            Ok(NativeValue::HeapArray(
                [0, 8, 16].map(|offset| self.load(types::I64, address, offset)),
            ))
        } else {
            Ok(NativeValue::Aggregate(address))
        }
    }

    fn write(
        &mut self,
        place: Place,
        ty: &Type,
        value: NativeValue,
        span: Span,
    ) -> Result<(), Diagnostic> {
        if let Place::Local(id) = place {
            match (self.storage[id], value) {
                (Storage::Unit, NativeValue::Unit) => return Ok(()),
                (Storage::Scalar(var), NativeValue::Scalar(value)) => {
                    self.builder.def_var(var, value);
                    return Ok(());
                }
                (Storage::Pair(data, len), NativeValue::Pair(data_value, len_value)) => {
                    self.builder.def_var(data, data_value);
                    self.builder.def_var(len, len_value);
                    return Ok(());
                }
                (Storage::HeapArray(fields), NativeValue::HeapArray(values)) => {
                    for (field, value) in fields.into_iter().zip(values) {
                        self.builder.def_var(field, value);
                    }
                    return Ok(());
                }
                (Storage::Stack(_) | Storage::Incoming(_), _) => {}
                _ => {
                    return Err(unsupported(
                        span,
                        "value has an incompatible native representation",
                    ));
                }
            }
        }
        let address = self.address(place, span)?;
        match value {
            NativeValue::Unit => {
                let value = self.builder.ins().iconst(types::I8, 0);
                self.store(value, address, 0);
            }
            NativeValue::Scalar(value) => self.store(value, address, 0),
            NativeValue::Pair(data, len) => {
                self.store(data, address, 0);
                self.store(len, address, 8);
            }
            NativeValue::HeapArray(fields) => {
                for (offset, value) in [0, 8, 16].into_iter().zip(fields) {
                    self.store(value, address, offset);
                }
            }
            NativeValue::Aggregate(source) => self.copy(address, source, layout(ty, span)?, false),
        }
        Ok(())
    }

    fn copy(&mut self, destination: Value, source: Value, layout: Layout, disjoint: bool) {
        if destination != source {
            self.builder.emit_small_memory_copy(
                self.module.target_config(),
                destination,
                source,
                u64::from(layout.size),
                1,
                1,
                disjoint,
                MemFlagsData::new(),
            );
        }
    }

    fn offset(&mut self, address: Value, offset: u32) -> Value {
        if offset == 0 {
            address
        } else {
            self.builder.ins().iadd_imm_u(address, i64::from(offset))
        }
    }

    fn load(&mut self, ty: ir::Type, address: Value, offset: i32) -> Value {
        self.builder
            .ins()
            .load(ty, MemFlagsData::new(), address, offset)
    }

    fn store(&mut self, value: Value, address: Value, offset: i32) {
        self.builder
            .ins()
            .store(MemFlagsData::new(), value, address, offset);
    }

    fn element_address(&mut self, address: Value, index: Value, element: Layout) -> Value {
        let ty = self.builder.func.dfg.value_type(index);
        let index = if ty == types::I64 {
            index
        } else {
            self.builder.ins().uextend(types::I64, index)
        };
        let offset = self
            .builder
            .ins()
            .imul_imm_u(index, i64::from(element.size));
        self.builder.ins().iadd(address, offset)
    }

    fn array_data(&mut self, array: &Expr) -> Result<Value, Diagnostic> {
        if let Some((data, _)) = self.array_data_and_length(array)? {
            return Ok(data);
        }
        match &array.ty {
            Type::Inline(..) => {
                let place = self.place(array)?;
                self.address(place, array.span)
            }
            Type::Ptr { inner, .. } if matches!(inner.as_ref(), Type::Inline(..)) => {
                self.scalar_value(array)
            }
            ty if layout::is_slice(ty) => match self.value(array)? {
                NativeValue::Pair(data, _) => Ok(data),
                _ => Err(unsupported(
                    array.span,
                    "slice value has an incompatible native representation",
                )),
            },
            _ => Err(unsupported(
                array.span,
                "indexed access without inline array or slice storage",
            )),
        }
    }

    fn scalar_value(&mut self, expr: &Expr) -> Result<Value, Diagnostic> {
        self.value(expr)?.scalar(expr.span)
    }

    fn value(&mut self, expr: &Expr) -> Result<NativeValue, Diagnostic> {
        // Keep recursive scalar expressions and calls off the larger stack
        // frame used to construct aggregate and ownership values.
        match &expr.kind {
            E::Binary(op, left, right) => self.binary(*op, left, right, expr),
            E::Call(id, args, _, types) if types.is_empty() => {
                let Some(function) = self.functions.get(id) else {
                    return Err(unsupported(
                        expr.span,
                        "call has no resolved native declaration",
                    ));
                };
                if let Some(stride) = function.prefix_stride {
                    let [src, dst] = args.as_slice() else {
                        return Err(unsupported(expr.span, "shared copy requires two slices"));
                    };
                    let NativeValue::Pair(src, _) = self.value(src)? else {
                        return Err(unsupported(expr.span, "shared copy source is not a slice"));
                    };
                    let NativeValue::Pair(dst, len) = self.value(dst)? else {
                        return Err(unsupported(
                            expr.span,
                            "shared copy destination is not a slice",
                        ));
                    };
                    let stride = self.builder.ins().iconst(types::I64, i64::from(stride));
                    let callee = self
                        .module
                        .declare_func_in_func(function.id, self.builder.func);
                    self.builder.ins().call(callee, &[src, dst, len, stride]);
                    return Ok(NativeValue::Scalar(len));
                }
                let callee = self
                    .module
                    .declare_func_in_func(function.id, self.builder.func);
                let mut captured = Vec::new();
                let result = self.call(
                    CallTarget::Direct(callee),
                    &function.abi,
                    None,
                    args,
                    expr.span,
                    (!function.trust_checks.is_empty()).then_some(&mut captured),
                )?;
                for guard in &function.trust_checks {
                    let returned = result.scalar(guard.span)?;
                    let ok = self
                        .trust_predicate(
                            &guard.predicate,
                            returned,
                            &captured,
                            &expr.ty,
                            guard.span,
                        )
                        .map_err(|diagnostic| *diagnostic)?;
                    self.builder.ins().trapz(ok, TrapCode::unwrap_user(2));
                }
                Ok(result)
            }
            _ => self.value_other(expr),
        }
    }

    fn value_other(&mut self, expr: &Expr) -> Result<NativeValue, Diagnostic> {
        let span = expr.span;
        let result = match &expr.kind {
            E::Int(bits) if expr.ty == Type::CFloat(32) => {
                self.builder.ins().f32const(Ieee32::with_bits(*bits as u32))
            }
            E::Int(bits) if expr.ty == Type::CFloat(64) => {
                self.builder.ins().f64const(Ieee64::with_bits(*bits as u64))
            }
            E::Int(n) => {
                let Some(ty) = scalar(&expr.ty) else {
                    return Err(unsupported(
                        span,
                        "integer literal needs a concrete integer type",
                    ));
                };
                self.builder.ins().iconst(ty, *n as i64)
            }
            E::Bool(value) => self.builder.ins().iconst(types::I8, i64::from(*value)),
            E::Char(value) => self
                .builder
                .ins()
                .iconst(types::I32, i64::from(*value as u32)),
            E::Unit => return Ok(NativeValue::Unit),
            E::Alloc(initializer) if expr.ty.optional_boxed_payload().is_some() => {
                self.try_alloc(initializer, span)?
            }
            E::Local(id) if expr.ty.needs_drop() => {
                let place = Place::Local(*id);
                let value = self.read(place, &expr.ty, span)?;
                let value = if let NativeValue::Aggregate(src) = value {
                    let shape = layout(&expr.ty, span)?;
                    let saved = self.temporary(shape);
                    self.copy(saved, src, shape, true);
                    NativeValue::Aggregate(saved)
                } else {
                    value
                };
                self.clear_owner(place, &expr.ty, span)?;
                return Ok(value);
            }
            E::Text(bytes) if super::utf8_view(&expr.ty) || crate::ffi::c_str_view(&expr.ty) => {
                // Literal storage is read-only and equal literals may share an address.
                let id = if let Some(&id) = self.string_literals.get(bytes.as_str()) {
                    id
                } else {
                    let id = self
                        .module
                        .declare_anonymous_data(false, false)
                        .map_err(|error| backend_error(span, error))?;
                    let mut contents = DataDescription::new();
                    contents.define(if bytes.is_empty() {
                        vec![0].into()
                    } else {
                        bytes.as_bytes().into()
                    });
                    self.module
                        .define_data(id, &contents)
                        .map_err(|error| backend_error(span, error))?;
                    self.string_literals.insert(bytes.clone(), id);
                    id
                };
                let location = self.module.declare_data_in_func(id, self.builder.func);
                let data = self.builder.ins().symbol_value(types::I64, location);
                if super::utf8_view(&expr.ty) {
                    let len = self.builder.ins().iconst(types::I64, bytes.len() as i64);
                    return Ok(NativeValue::Pair(data, len));
                }
                data
            }
            E::OwnedString(op, args) => return self.owned_string(expr, *op, args),
            E::HashMap(op, args) => return self.hash_map(expr, *op, args),
            E::StringFromBytes(input) => {
                let NativeValue::Pair(data, len) = self.value(input)? else {
                    return Err(unsupported(span, "UTF-8 validation needs a byte slice"));
                };
                let valid = self.valid_utf8(data, len, span)?;
                let address = self.temporary(layout(&expr.ty, span)?);
                self.store(valid, address, 0);
                let payload = self.offset(address, layout::payload_offset(&Type::String, span)?);
                self.write(
                    Place::Address(payload),
                    &Type::String,
                    NativeValue::Pair(data, len),
                    span,
                )?;
                return Ok(NativeValue::Aggregate(address));
            }
            E::Field(base, field) if base.ty.is_copy() => {
                let address = self.value(base)?.address(base.span)?;
                let offset = layout::field_offset(&base.ty, *field, span)?;
                let field = self.offset(address, offset);
                return self.read(Place::Address(field), &expr.ty, span);
            }
            E::Local(_) | E::Static(_) | E::Deref(_) | E::Field(..) | E::Index(..) => {
                if expr.ty.needs_drop() {
                    return Err(unsupported(
                        span,
                        "a native ownership move needs a named local",
                    ));
                }
                let place = self.place(expr)?;
                return self.read(place, &expr.ty, span);
            }
            E::Borrow { place, .. } if !layout::is_slice(&expr.ty) => {
                let address = self.place(place)?;
                self.address(address, span)?
            }
            E::Neg(inner) => {
                let value = self.scalar_value(inner)?;
                if matches!(inner.ty, Type::CFloat(_)) {
                    self.builder.ins().fneg(value)
                } else {
                    self.builder.ins().ineg(value)
                }
            }
            E::IntBits(op, left, right) => {
                use crate::ir::IntBitsOp::*;
                let left = self.scalar_value(left)?;
                let mut right = self.scalar_value(right)?;
                let ty = self.builder.func.dfg.value_type(left);
                if self.builder.func.dfg.value_type(right) != ty {
                    // Hue has proved the shift count is smaller than ty.bits().
                    right = self.builder.ins().ireduce(ty, right);
                }
                let instructions = self.builder.ins();
                match op {
                    Shl => instructions.ishl(left, right),
                    Shr => instructions.ushr(left, right),
                    And => instructions.band(left, right),
                    Or => instructions.bor(left, right),
                    Xor => instructions.bxor(left, right),
                }
            }
            E::IntCast(inner) => {
                let value = self.scalar_value(inner)?;
                let from = self.builder.func.dfg.value_type(value);
                let to = scalar(&expr.ty).expect("typed integer conversion");
                if from.bits() > to.bits() {
                    self.builder.ins().ireduce(to, value)
                } else if from.bits() < to.bits() {
                    if matches!(inner.ty, Type::Int(Int { signed: true, .. })) {
                        self.builder.ins().sextend(to, value)
                    } else {
                        self.builder.ins().uextend(to, value)
                    }
                } else {
                    value
                }
            }
            E::Not(inner) => {
                let value = self.scalar_value(inner)?;
                self.builder.ins().icmp_imm_u(IntCC::Equal, value, 0)
            }
            E::RawIsNull(pointer) => {
                let pointer = self.scalar_value(pointer)?;
                self.builder.ins().icmp_imm_u(IntCC::Equal, pointer, 0)
            }
            E::RawToRef { pointer, .. } => return self.value(pointer),
            E::RawInit { pointer, value } => {
                let address = self.scalar_value(pointer)?;
                let result = self.value(value)?;
                self.write(Place::Address(address), &value.ty, result, span)?;
                return Ok(NativeValue::Unit);
            }
            E::Inner(option) if option.ty.optional_boxed_payload().is_some() => {
                return self.value(option);
            }
            E::Inner(option) => {
                let address = self.value(option)?.address(option.span)?;
                let offset = layout::payload_offset(&expr.ty, span)?;
                let payload = self.offset(address, offset);
                return self.read(Place::Address(payload), &expr.ty, span);
            }
            E::PackTraitRef { reference, methods }
            | E::PackTraitOwner {
                owner: reference,
                methods,
            } => {
                let Some(&table) = self.trait_tables.get(methods) else {
                    return Err(unsupported(span, "trait value has no native witness"));
                };
                let data = self.scalar_value(reference)?;
                let symbol = self.module.declare_data_in_func(table, self.builder.func);
                let witness = self.builder.ins().symbol_value(types::I64, symbol);
                return Ok(NativeValue::Pair(data, witness));
            }
            E::BorrowTraitOwner(owner) => {
                let place = self.place(owner)?;
                return self.read(place, &owner.ty, span);
            }
            E::PackTraitInline { value, methods } => {
                let Some(&table) = self.trait_tables.get(methods) else {
                    return Err(unsupported(span, "trait value has no native witness"));
                };
                let contents = self.value(value)?;
                let descriptor = layout(&expr.ty, span)?;
                let address = self.temporary(descriptor);
                // Copies of the full descriptor may include the unused payload and tail.
                let zero = self.builder.ins().iconst(types::I64, 0);
                for offset in (0..descriptor.size as i32).step_by(8) {
                    self.store(zero, address, offset);
                }
                self.write(Place::Address(address), &value.ty, contents, value.span)?;
                let symbol = self.module.declare_data_in_func(table, self.builder.func);
                let witness = self.builder.ins().symbol_value(types::I64, symbol);
                self.store(witness, address, INLINE_TRAIT_PAYLOAD_BYTES as i32);
                return Ok(NativeValue::Aggregate(address));
            }
            E::BorrowTraitInline(value) => {
                let place = self.place(value)?;
                let data = self.address(place, span)?;
                let witness = self.load(types::I64, data, INLINE_TRAIT_PAYLOAD_BYTES as i32);
                return Ok(NativeValue::Pair(data, witness));
            }
            E::TraitOwnerData(owner) => {
                if matches!(owner.ty, Type::TraitRef(_)) {
                    let NativeValue::Pair(data, _) = self.value(owner)? else {
                        return Err(unsupported(
                            span,
                            "trait reference requires a native descriptor",
                        ));
                    };
                    return Ok(NativeValue::Scalar(data));
                }
                let place = self.place(owner)?;
                if matches!(owner.ty, Type::TraitInline(_)) {
                    return Ok(NativeValue::Scalar(self.address(place, span)?));
                }
                let NativeValue::Pair(data, _) = self.read(place, &owner.ty, span)? else {
                    return Err(unsupported(
                        span,
                        "trait owner requires a native descriptor",
                    ));
                };
                data
            }
            E::CallTrait {
                receiver,
                slot,
                args,
            } => {
                let method = trait_call_method(&expr.ty, expr.span, receiver, *slot, args)?;
                let NativeValue::Pair(data, witness) = self.value(receiver)? else {
                    return Err(unsupported(
                        receiver.span,
                        "trait dispatch requires a native descriptor",
                    ));
                };
                let method_ptr = self.load(types::I64, witness, trait_slot_offset(*slot, span)?);
                // Each witness method takes a thin data address as the first argument.
                let abi = Abi::new(
                    self.module,
                    std::iter::once(&Type::USIZE).chain(&method.params),
                    &method.ret,
                    false,
                    span,
                )?;
                let signature = self.builder.import_signature(abi.signature.clone());
                return self.call(
                    CallTarget::Indirect(signature, method_ptr),
                    &abi,
                    Some(data),
                    args,
                    span,
                    None,
                );
            }
            E::FunctionRef(id) => {
                let Some(function) = self.functions.get(id) else {
                    return Err(unsupported(
                        span,
                        "function reference has no resolved native declaration",
                    ));
                };
                if function.prefix_stride.is_some() || !function.abi.hue_compatible() {
                    return Err(unsupported(
                        span,
                        "indirect reference to a foreign function with a different aggregate ABI",
                    ));
                }
                let callee = self
                    .module
                    .declare_func_in_func(function.id, self.builder.func);
                self.builder.ins().func_addr(types::I64, callee)
            }
            E::CallIndirect(target, args, _) => {
                let Type::Function { params, ret, .. } = &target.ty else {
                    return Err(unsupported(span, "indirect call needs a function type"));
                };
                let address = self.scalar_value(target)?;
                let abi = Abi::new(self.module, params.iter(), ret, false, span)?;
                let signature = self.builder.import_signature(abi.signature.clone());
                return self.call(
                    CallTarget::Indirect(signature, address),
                    &abi,
                    None,
                    args,
                    span,
                    None,
                );
            }
            E::InlineC(inline) => {
                let signature = &inline.contract;
                let abi = Abi::new(
                    self.module,
                    signature.params.iter().map(|parameter| &parameter.ty),
                    &signature.ret,
                    true,
                    span,
                )?;
                let name = super::inline_name(inline);
                let id = self
                    .module
                    .declare_function(&name, Linkage::Import, &abi.signature)
                    .map_err(|e| backend_error(span, e))?;
                let callee = self.module.declare_func_in_func(id, self.builder.func);
                return self.call(
                    CallTarget::Direct(callee),
                    &abi,
                    None,
                    &inline.arguments,
                    span,
                    None,
                );
            }
            E::Record(fields) => {
                let address = self.temporary(layout(&expr.ty, span)?);
                for (id, field) in fields {
                    let offset = layout::field_offset(&expr.ty, *id, span)?;
                    let destination = self.offset(address, offset);
                    let value = self.value(field)?;
                    self.write(Place::Address(destination), &field.ty, value, field.span)?;
                }
                return Ok(NativeValue::Aggregate(address));
            }
            E::Array(elements) => {
                let address = self.temporary(layout(&expr.ty, span)?);
                for (id, element) in elements.iter().enumerate() {
                    let offset = layout(&element.ty, element.span)?.size * id as u32;
                    let destination = self.offset(address, offset);
                    let value = self.value(element)?;
                    self.write(
                        Place::Address(destination),
                        &element.ty,
                        value,
                        element.span,
                    )?;
                }
                return Ok(NativeValue::Aggregate(address));
            }
            E::HeapArray(elements) if elements.is_empty() => {
                let zero = self.builder.ins().iconst(types::I64, 0);
                return Ok(NativeValue::HeapArray([zero; 3]));
            }
            E::TryPush(array, candidate) | E::PushWithinCapacity(array, candidate) => self
                .try_push(
                    array,
                    candidate,
                    matches!(expr.kind, E::PushWithinCapacity(..)),
                    span,
                )?,
            E::DataPush {
                array,
                item,
                fallible,
            } => {
                return self.data_push(array, item, *fallible, span);
            }
            E::DataPop(array) => return self.data_pop(array, &expr.ty, span),
            E::DataCapacity(array) => {
                let Type::DataArray(_, capacity) = &array.ty else {
                    return Err(unsupported(
                        span,
                        "capacity requires a bounded data-stack local",
                    ));
                };
                self.place(array)?;
                self.builder.ins().iconst(types::I64, *capacity as i64)
            }
            E::None if expr.ty.optional_boxed_payload().is_some() => {
                self.builder.ins().iconst(types::I64, 0)
            }
            E::Some(payload) if expr.ty.optional_boxed_payload().is_some() => {
                return self.value(payload);
            }
            E::None | E::Some(_) => {
                let option_layout = layout(&expr.ty, span)?;
                let address = self.temporary(option_layout);
                if let E::Some(payload) = &expr.kind {
                    let value = self.value(payload)?;
                    let tag = self.builder.ins().iconst(types::I8, 1);
                    self.store(tag, address, 0);
                    let payload_address =
                        self.offset(address, layout::payload_offset(&payload.ty, span)?);
                    self.write(
                        Place::Address(payload_address),
                        &payload.ty,
                        value,
                        payload.span,
                    )?;
                } else {
                    let tag = self.builder.ins().iconst(types::I8, 0);
                    self.store(tag, address, 0);
                }
                return Ok(NativeValue::Aggregate(address));
            }
            E::Len(array) => self.length(array)?,
            E::Slice(array) => {
                if let Some((data, len)) = self.array_data_and_length(array)? {
                    return Ok(NativeValue::Pair(data, len));
                }
                let value = self.value(array)?;
                if let NativeValue::Pair(..) = value {
                    return Ok(value);
                }
                let Type::Ptr { inner, .. } = &array.ty else {
                    return Err(unsupported(
                        span,
                        "slice conversion needs an array reference",
                    ));
                };
                let Type::Inline(_, len) = inner.as_ref() else {
                    return Err(unsupported(
                        span,
                        "slice conversion needs inline array storage",
                    ));
                };
                let len = self.builder.ins().iconst(types::I64, *len as i64);
                return Ok(NativeValue::Pair(value.scalar(array.span)?, len));
            }
            E::Subslice { base, start, end } => {
                let data = self.array_data(base)?;
                let start = self.scalar_value(start)?;
                let end = self.scalar_value(end)?;
                let len = self.builder.ins().isub(end, start);
                let element = layout::slice_element(&expr.ty, span)?;
                let data = self.element_address(data, start, layout(element, span)?);
                return Ok(NativeValue::Pair(data, len));
            }
            _ => return Err(unsupported(span, super::unsupported_expression(&expr.kind))),
        };
        Ok(NativeValue::Scalar(result))
    }

    fn valid_utf8(&mut self, data: Value, len: Value, span: Span) -> Result<Value, Diagnostic> {
        let id = match *self.utf8_table {
            Some(id) => id,
            None => {
                let id = self
                    .module
                    .declare_anonymous_data(false, false)
                    .map_err(|error| backend_error(span, error))?;
                let mut desc = DataDescription::new();
                desc.define(super::utf8::table().into());
                self.module
                    .define_data(id, &desc)
                    .map_err(|error| backend_error(span, error))?;
                *self.utf8_table = Some(id);
                id
            }
        };
        let location = self.module.declare_data_in_func(id, self.builder.func);
        let table = self.builder.ins().symbol_value(types::I64, location);
        let head = self.builder.create_block();
        let body = self.builder.create_block();
        let done = self.builder.create_block();
        let index = self.builder.append_block_param(head, types::I64);
        let state = self.builder.append_block_param(head, types::I64);
        let zero = self.builder.ins().iconst(types::I64, 0);
        self.builder.ins().jump(head, &[zero.into(), zero.into()]);
        self.builder.switch_to_block(head);
        let more = self.builder.ins().icmp(IntCC::UnsignedLessThan, index, len);
        self.builder.ins().brif(more, body, &[], done, &[]);
        self.builder.switch_to_block(body);
        self.builder.seal_block(body);
        let pointer = self.builder.ins().iadd(data, index);
        let byte = self.load(types::I8, pointer, 0);
        let byte = self.builder.ins().uextend(types::I64, byte);
        let row = self.builder.ins().ishl_imm_u(state, 8);
        let slot = self.builder.ins().iadd(row, byte);
        let address = self.builder.ins().iadd(table, slot);
        let next = self.load(types::I8, address, 0);
        let next = self.builder.ins().uextend(types::I64, next);
        let index = self.builder.ins().iadd_imm_u(index, 1);
        self.builder.ins().jump(head, &[index.into(), next.into()]);
        self.builder.seal_block(head);
        self.builder.switch_to_block(done);
        self.builder.seal_block(done);
        Ok(self.builder.ins().icmp_imm_u(IntCC::Equal, state, 0))
    }

    fn length(&mut self, array: &Expr) -> Result<Value, Diagnostic> {
        if let Some((_, len)) = self.array_data_and_length(array)? {
            return Ok(len);
        }
        let len = match &array.ty {
            Type::String => {
                if let NativeValue::Pair(_, len) = self.value(array)? {
                    return Ok(len);
                }
                return Err(unsupported(array.span, "invalid UTF-8 descriptor"));
            }
            Type::Inline(_, len) => {
                self.place(array)?;
                *len
            }
            Type::Ptr { inner, .. } => {
                let value = self.value(array)?;
                if let NativeValue::Pair(_, len) = value {
                    return Ok(len);
                }
                let Type::Inline(_, len) = inner.as_ref() else {
                    return Err(unsupported(array.span, "length needs an array or slice"));
                };
                *len
            }
            _ => return Err(unsupported(array.span, "length needs an array or slice")),
        };
        Ok(self.builder.ins().iconst(types::I64, len as i64))
    }

    fn binary(
        &mut self,
        op: BinOp,
        left: &Expr,
        right: &Expr,
        expr: &Expr,
    ) -> Result<NativeValue, Diagnostic> {
        match op {
            BinOp::And | BinOp::Or => {
                let value = self.scalar_value(left)?;
                let fallback = self.builder.create_block();
                let join = self.builder.create_block();
                let result = self.builder.append_block_param(join, types::I8);
                let direct = [ir::BlockArg::Value(value)];
                if op == BinOp::And {
                    self.builder.ins().brif(value, fallback, &[], join, &direct);
                } else {
                    self.builder.ins().brif(value, join, &direct, fallback, &[]);
                }
                self.builder.switch_to_block(fallback);
                self.builder.seal_block(fallback);
                let value = self.scalar_value(right)?;
                self.builder.ins().jump(join, &[ir::BlockArg::Value(value)]);
                self.builder.switch_to_block(join);
                self.builder.seal_block(join);
                Ok(NativeValue::Scalar(result))
            }
            BinOp::Coalesce if left.ty.optional_boxed_payload().is_some() => {
                let pointer = self.scalar_value(left)?;
                let fallback = self.builder.create_block();
                let join = self.builder.create_block();
                let result = self.builder.append_block_param(join, types::I64);
                let present = self.builder.ins().icmp_imm_u(IntCC::NotEqual, pointer, 0);
                self.builder.ins().brif(
                    present,
                    join,
                    &[ir::BlockArg::Value(pointer)],
                    fallback,
                    &[],
                );
                self.builder.switch_to_block(fallback);
                self.builder.seal_block(fallback);
                let value = self.scalar_value(right)?;
                self.builder.ins().jump(join, &[ir::BlockArg::Value(value)]);
                self.builder.switch_to_block(join);
                self.builder.seal_block(join);
                Ok(NativeValue::Scalar(result))
            }
            BinOp::Eq | BinOp::Ne
                if super::tagged_owner(&left.ty)
                    && (matches!(left.kind, E::None) || matches!(right.kind, E::None)) =>
            {
                let option = if matches!(left.kind, E::None) {
                    right
                } else {
                    left
                };
                let named = super::projected_place(option);
                let address = if named {
                    let place = self.place(option)?;
                    self.address(place, option.span)?
                } else {
                    self.value(option)?.address(option.span)?
                };
                let tag = self.load(types::I8, address, 0);
                let cc = if op == BinOp::Eq {
                    IntCC::Equal
                } else {
                    IntCC::NotEqual
                };
                let result = self.builder.ins().icmp_imm_u(cc, tag, 0);
                if !named {
                    self.drop_owned_value(
                        NativeValue::Aggregate(address),
                        &option.ty,
                        option.span,
                    )?;
                }
                Ok(NativeValue::Scalar(result))
            }
            BinOp::Eq | BinOp::Ne
                if left.ty.optional_boxed_payload().is_some()
                    && (matches!(left.kind, E::None) || matches!(right.kind, E::None)) =>
            {
                let option = if matches!(left.kind, E::None) {
                    right
                } else {
                    left
                };
                let named = super::projected_place(option);
                let pointer = if named {
                    let place = self.place(option)?;
                    self.read(place, &option.ty, option.span)?
                        .scalar(option.span)?
                } else {
                    self.scalar_value(option)?
                };
                let condition = if op == BinOp::Eq {
                    IntCC::Equal
                } else {
                    IntCC::NotEqual
                };
                let result = self.builder.ins().icmp_imm_u(condition, pointer, 0);
                if !named {
                    self.drop_owner(pointer, option.span)?;
                }
                Ok(NativeValue::Scalar(result))
            }
            BinOp::Coalesce => {
                let option = self.value(left)?.address(left.span)?;
                let present = self.load(types::I8, option, 0);
                let output = self.local_storage(&expr.ty, false, expr.span)?;
                let some = self.builder.create_block();
                let none = self.builder.create_block();
                let join = self.builder.create_block();
                self.builder.ins().brif(present, some, &[], none, &[]);
                self.builder.switch_to_block(some);
                self.builder.seal_block(some);
                let payload = self.offset(option, layout::payload_offset(&expr.ty, expr.span)?);
                let value = self.read(Place::Address(payload), &expr.ty, expr.span)?;
                self.write(output, &expr.ty, value, expr.span)?;
                self.builder.ins().jump(join, &[]);
                self.builder.switch_to_block(none);
                self.builder.seal_block(none);
                let value = self.value(right)?;
                self.write(output, &expr.ty, value, expr.span)?;
                self.builder.ins().jump(join, &[]);
                self.builder.switch_to_block(join);
                self.builder.seal_block(join);
                self.read(output, &expr.ty, expr.span)
            }
            BinOp::Eq | BinOp::Ne
                if matches!(left.ty, Type::Option(_))
                    && (matches!(left.kind, E::None) || matches!(right.kind, E::None)) =>
            {
                let (left, right) = (
                    self.value(left)?.address(left.span)?,
                    self.value(right)?.address(right.span)?,
                );
                let left = self.load(types::I8, left, 0);
                let right = self.load(types::I8, right, 0);
                let condition = if op == BinOp::Eq {
                    IntCC::Equal
                } else {
                    IntCC::NotEqual
                };
                Ok(NativeValue::Scalar(
                    self.builder.ins().icmp(condition, left, right),
                ))
            }
            BinOp::Eq | BinOp::Ne if matches!(left.ty, Type::Record(_)) => {
                let mut lhs = self.value(left)?.address(left.span)?;
                if has_effect(right) {
                    let shape = layout(&left.ty, left.span)?;
                    let snapshot = self.temporary(shape);
                    self.copy(snapshot, lhs, shape, true);
                    lhs = snapshot;
                }
                let rhs = self.value(right)?.address(right.span)?;
                self.aggregate_comparison(op, &left.ty, lhs, rhs, expr.span)
                    .map(NativeValue::Scalar)
            }
            _ => {
                let values = (self.scalar_value(left)?, self.scalar_value(right)?);
                Ok(NativeValue::Scalar(self.scalar_binary(
                    op, values.0, values.1, &left.ty, expr.span,
                )?))
            }
        }
    }

    fn aggregate_comparison(
        &mut self,
        op: BinOp,
        ty: &Type,
        left: Value,
        right: Value,
        span: Span,
    ) -> Result<Value, Diagnostic> {
        let equal = self.builder.create_block();
        let unequal = self.builder.create_block();
        let join = self.builder.create_block();
        let result = self.builder.append_block_param(join, types::I8);
        self.branch_equal(ty, left, right, equal, unequal, span)?;
        for (block, value) in [(equal, op == BinOp::Eq), (unequal, op == BinOp::Ne)] {
            self.builder.switch_to_block(block);
            self.builder.seal_block(block);
            let value = self.builder.ins().iconst(types::I8, i64::from(value));
            self.builder.ins().jump(join, &[ir::BlockArg::Value(value)]);
        }
        self.builder.switch_to_block(join);
        self.builder.seal_block(join);
        Ok(result)
    }

    fn branch_equal(
        &mut self,
        ty: &Type,
        left: Value,
        right: Value,
        equal: Block,
        unequal: Block,
        span: Span,
    ) -> Result<(), Diagnostic> {
        match ty {
            Type::Unit => {
                self.builder.ins().jump(equal, &[]);
            }
            Type::Int(_) | Type::Bool | Type::Char | Type::CFloat(_) => {
                let native = scalar(ty).ok_or_else(|| unsupported(span, "equality operand"))?;
                let lhs = self.load(native, left, 0);
                let rhs = self.load(native, right, 0);
                let condition = self.scalar_binary(BinOp::Eq, lhs, rhs, ty, span)?;
                self.builder.ins().brif(condition, equal, &[], unequal, &[]);
            }
            Type::Record(record) => {
                if let Some(payloads) = &record.enum_payloads {
                    let tag = scalar(&record.fields[0].ty)
                        .ok_or_else(|| unsupported(span, "enum tag"))?;
                    let lhs_tag = self.load(tag, left, 0);
                    let rhs_tag = self.load(tag, right, 0);
                    let same = self.builder.ins().icmp(IntCC::Equal, lhs_tag, rhs_tag);
                    let mut dispatch = Switch::new();
                    let cases: Vec<_> = payloads
                        .iter()
                        .enumerate()
                        .filter_map(|(tag, field)| {
                            let field = (*field)?;
                            let case = self.builder.create_block();
                            dispatch.set_entry(tag as u128, case);
                            Some((field, case))
                        })
                        .collect();
                    if cases.is_empty() {
                        self.builder.ins().brif(same, equal, &[], unequal, &[]);
                    } else {
                        let same_tag = self.builder.create_block();
                        self.builder.ins().brif(same, same_tag, &[], unequal, &[]);
                        self.builder.switch_to_block(same_tag);
                        self.builder.seal_block(same_tag);
                        dispatch.emit(&mut self.builder, lhs_tag, equal);
                        for (field, case) in cases {
                            self.builder.switch_to_block(case);
                            self.builder.seal_block(case);
                            let offset = layout::field_offset(ty, field, span)?;
                            let lhs = self.offset(left, offset);
                            let rhs = self.offset(right, offset);
                            self.branch_equal(
                                &record.fields[field].ty,
                                lhs,
                                rhs,
                                equal,
                                unequal,
                                span,
                            )?;
                        }
                    }
                } else {
                    for (index, field) in record.fields.iter().enumerate() {
                        if field.ty == Type::Unit {
                            continue;
                        }
                        let next = self.builder.create_block();
                        let offset = layout::field_offset(ty, index, span)?;
                        let lhs = self.offset(left, offset);
                        let rhs = self.offset(right, offset);
                        self.branch_equal(&field.ty, lhs, rhs, next, unequal, span)?;
                        self.builder.switch_to_block(next);
                        self.builder.seal_block(next);
                    }
                    self.builder.ins().jump(equal, &[]);
                }
            }
            _ => return Err(unsupported(span, format!("equality of `{ty}`"))),
        }
        Ok(())
    }

    fn scalar_binary(
        &mut self,
        op: BinOp,
        left: Value,
        right: Value,
        ty: &Type,
        span: Span,
    ) -> Result<Value, Diagnostic> {
        if matches!(ty, Type::CFloat(_)) {
            let ins = self.builder.ins();
            return Ok(match op {
                BinOp::Add => ins.fadd(left, right),
                BinOp::Sub => ins.fsub(left, right),
                BinOp::Mul => ins.fmul(left, right),
                BinOp::Div => ins.fdiv(left, right),
                BinOp::Eq => ins.fcmp(FloatCC::Equal, left, right),
                BinOp::Ne => ins.fcmp(FloatCC::NotEqual, left, right),
                BinOp::Lt => ins.fcmp(FloatCC::LessThan, left, right),
                BinOp::Le => ins.fcmp(FloatCC::LessThanOrEqual, left, right),
                BinOp::Gt => ins.fcmp(FloatCC::GreaterThan, left, right),
                BinOp::Ge => ins.fcmp(FloatCC::GreaterThanOrEqual, left, right),
                _ => {
                    return Err(unsupported(
                        span,
                        "floating point operation has no native instruction",
                    ));
                }
            });
        }
        let signed = matches!(ty, Type::Int(number) if number.signed);
        let ins = self.builder.ins();
        Ok(match op {
            BinOp::Add => ins.iadd(left, right),
            BinOp::Sub => ins.isub(left, right),
            BinOp::Mul => ins.imul(left, right),
            BinOp::Div if signed => ins.sdiv(left, right),
            BinOp::Div => ins.udiv(left, right),
            BinOp::Rem if signed => ins.srem(left, right),
            BinOp::Rem => ins.urem(left, right),
            BinOp::Eq => ins.icmp(IntCC::Equal, left, right),
            BinOp::Ne => ins.icmp(IntCC::NotEqual, left, right),
            BinOp::Lt if signed => ins.icmp(IntCC::SignedLessThan, left, right),
            BinOp::Lt => ins.icmp(IntCC::UnsignedLessThan, left, right),
            BinOp::Le if signed => ins.icmp(IntCC::SignedLessThanOrEqual, left, right),
            BinOp::Le => ins.icmp(IntCC::UnsignedLessThanOrEqual, left, right),
            BinOp::Gt if signed => ins.icmp(IntCC::SignedGreaterThan, left, right),
            BinOp::Gt => ins.icmp(IntCC::UnsignedGreaterThan, left, right),
            BinOp::Ge if signed => ins.icmp(IntCC::SignedGreaterThanOrEqual, left, right),
            BinOp::Ge => ins.icmp(IntCC::UnsignedGreaterThanOrEqual, left, right),
            _ => {
                return Err(unsupported(
                    span,
                    "operation requires short-circuit lowering",
                ));
            }
        })
    }

    fn trust_predicate(
        &mut self,
        expr: &super::plan::TrustPredicate,
        result: Value,
        args: &[NativeValue],
        ty: &Type,
        span: Span,
    ) -> Result<Value, Box<Diagnostic>> {
        use super::plan::{TrustBound as B, TrustPredicate as P};
        match expr {
            P::Compare(op, bound) => {
                let rhs = match *bound {
                    B::Literal(n) => {
                        let width = self.builder.func.dfg.value_type(result);
                        self.builder.ins().iconst(width, n as i64)
                    }
                    B::Scalar(i) => args[i].scalar(span)?,
                    B::SliceLength(i) => {
                        let NativeValue::Pair(_, len) = args[i] else {
                            return Err(
                                unsupported(span, "foreign bound needs a slice length").into()
                            );
                        };
                        len
                    }
                };
                self.scalar_binary(*op, result, rhs, ty, span)
                    .map_err(Box::new)
            }
            P::And(a, b) | P::Or(a, b) => {
                // Every leaf compares existing SSA values. Neither arm
                // can perform a load, call or trapping computation.
                let left = self.trust_predicate(a, result, args, ty, span)?;
                let right = self.trust_predicate(b, result, args, ty, span)?;
                Ok(if matches!(expr, P::And(..)) {
                    self.builder.ins().band(left, right)
                } else {
                    self.builder.ins().bor(left, right)
                })
            }
        }
    }

    fn call(
        &mut self,
        target: CallTarget,
        abi: &Abi,
        receiver: Option<Value>,
        args: &[Expr],
        span: Span,
        mut captured: Option<&mut Vec<NativeValue>>,
    ) -> Result<NativeValue, Diagnostic> {
        let params = &abi.params[usize::from(receiver.is_some())..];
        if args.len() != params.len() {
            return Err(unsupported(
                span,
                "argument count differs from the native declaration",
            ));
        }
        let mut arguments = Vec::with_capacity(abi.signature.params.len());
        let result_address = if let AbiValue::Indirect(layout) = abi.result {
            let address = self.temporary(layout);
            arguments.push(address);
            Some(address)
        } else {
            None
        };
        arguments.extend(receiver);
        for (arg, repr) in args.iter().zip(params) {
            let value = self.value(arg)?;
            // Keep source argument positions before the C ABI expands
            // each slice into a pointer and a length.
            if let Some(inputs) = &mut captured {
                inputs.push(value);
            }
            match (*repr, value) {
                (AbiValue::Unit, NativeValue::Unit) => {}
                (AbiValue::Scalar(_), NativeValue::Scalar(value)) => arguments.push(value),
                (AbiValue::Pair, NativeValue::Pair(data, len)) => arguments.extend([data, len]),
                (AbiValue::Indirect(layout), NativeValue::Aggregate(source)) => {
                    // Snapshot an aggregate argument before evaluating a later
                    // argument that can mutate the source storage through an alias.
                    let dest = self.temporary(layout);
                    self.copy(dest, source, layout, true);
                    arguments.push(dest);
                }
                (AbiValue::Packed(layout, register), NativeValue::Aggregate(source)) => {
                    arguments.push(self.pack(source, layout, register));
                }
                _ => {
                    return Err(unsupported(
                        arg.span,
                        "argument has an incompatible native representation",
                    ));
                }
            }
        }
        let call = match target {
            CallTarget::Direct(target) => self.builder.ins().call(target, &arguments),
            CallTarget::Indirect(signature, target) => self
                .builder
                .ins()
                .call_indirect(signature, target, &arguments),
        };
        Ok(match abi.result {
            AbiValue::Unit => NativeValue::Unit,
            AbiValue::Scalar(_) => NativeValue::Scalar(self.builder.inst_results(call)[0]),
            AbiValue::Pair => {
                let results = self.builder.inst_results(call);
                NativeValue::Pair(results[0], results[1])
            }
            AbiValue::Indirect(_) => NativeValue::Aggregate(result_address.unwrap()),
            AbiValue::Packed(layout, register) => {
                let value = self.builder.inst_results(call)[0];
                let address = self.temporary(layout);
                self.unpack(address, value, layout, register);
                NativeValue::Aggregate(address)
            }
        })
    }

    fn pack(&mut self, address: Value, layout: Layout, register: ir::Type) -> Value {
        if layout.size == register.bytes() {
            return self.load(register, address, 0);
        }
        let mut packed = self.builder.ins().iconst(register, 0);
        for offset in 0..layout.size {
            let value = self.load(types::I8, address, offset as i32);
            let value = self.builder.ins().uextend(register, value);
            let shifted = self.builder.ins().ishl_imm_u(value, i64::from(offset * 8));
            packed = self.builder.ins().bor(packed, shifted);
        }
        packed
    }

    fn unpack(&mut self, address: Value, value: Value, layout: Layout, register: ir::Type) {
        if layout.size == register.bytes() {
            self.store(value, address, 0);
            return;
        }
        for offset in 0..layout.size {
            let shifted = self.builder.ins().ushr_imm_u(value, i64::from(offset * 8));
            let byte = self.builder.ins().ireduce(types::I8, shifted);
            self.store(byte, address, offset as i32);
        }
    }
}

enum CallTarget {
    Direct(ir::FuncRef),
    Indirect(ir::SigRef, Value),
}
