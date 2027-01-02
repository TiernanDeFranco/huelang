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

mod bitwise_lanes;
mod parallel_codegen;
mod function_stencils;
pub(crate) use function_stencils::audit_artifact as audit_stencil_artifact;
mod data_stack;
mod growable;
mod fused_slice;
mod filter_lanes;
mod predicate_lanes;
mod packed_prefix;
mod record_snapshots;
mod array_snapshots;
use super::constant_tables;
mod record_map;
mod hash_map;
mod layout;
mod owned_string;
mod range_copy;
mod scalar_map;
mod shared_prefix;
mod small_inline;
mod memory_inline;
#[cfg(test)]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
mod tests;
use layout::{Abi, AbiValue, Layout, layout, scalar};

// SSE2 has no byte multiply. Compute low and high byte products
// independently in packed words, then restore the original lane order.
// Multiplication modulo 256 has the same bits for signed and unsigned lanes.
fn packed_byte_product(builder: &mut FunctionBuilder<'_>, lhs: Value, rhs: Value) -> Value {
    let flags = MemFlagsData::new().with_endianness(ir::Endianness::Little);
    let a = builder.ins().bitcast(types::I16X8, flags, lhs);
    let b = builder.ins().bitcast(types::I16X8, flags, rhs);
    let mask = builder.ins().iconst(types::I16, 255);
    let mask = builder.ins().splat(types::I16X8, mask);
    let low = builder.ins().imul(a, b);
    let low = builder.ins().band(low, mask);
    let high_a = builder.ins().ushr_imm_u(a, 8);
    let high_b = builder.ins().ushr_imm_u(b, 8);
    let high = builder.ins().imul(high_a, high_b);
    let high = builder.ins().ishl_imm_u(high, 8);
    let product = builder.ins().bor(low, high);
    builder.ins().bitcast(types::I8X16, flags, product)
}

// Exact unsigned conditional-subtract return. Speculate only the machine-level
// wrapping subtraction, whose unused result has no observable effect. Both
// operands are simple unaliased parameter values and both return edges are empty.
fn unsigned_sub_return_select<'a>(function: &'a Function, condition: &'a Expr, yes: usize, no: usize) -> Option<(&'a Expr,&'a Expr)> {
    let E::Binary(BinOp::Lt,a,b)=&condition.kind else{return None};
    let (E::Local(x),E::Local(cap))=(&a.kind,&b.kind)else{return None};
    if *x>=function.signature.params.len()||*cap>=function.signature.params.len()||function.address_taken.contains(x)||function.address_taken.contains(cap)||a.ty!=b.ty||!matches!(a.ty,Type::Int(i)if !i.signed){return None}
    let y=function.blocks.get(yes)?;let n=function.blocks.get(no)?;
    if !y.instructions.is_empty()||!n.instructions.is_empty(){return None}
    let (Terminator::Return(v),Terminator::Return(w))=(&y.end,&n.end)else{return None};
    let E::Binary(BinOp::Sub,l,r)=&w.kind else{return None};
    if v.ty!=a.ty||w.ty!=a.ty||l.ty!=a.ty||r.ty!=a.ty||!matches!(v.kind,E::Local(i)if i==*x)||!matches!(l.kind,E::Local(i)if i==*x)||!matches!(r.kind,E::Local(i)if i==*cap){return None}
    Some((a,b))
}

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

fn leaf_dce_relocations_clear(bytes: &[u8], names: &std::collections::HashSet<Vec<u8>>) -> bool {
    use object::{Object, ObjectSection, ObjectSymbol, RelocationTarget};
    let Ok(file) = object::File::parse(bytes) else { return false };
    let found = file.symbols().filter_map(|s| s.name_bytes().ok())
        .filter(|name| names.contains(*name)).count();
    if found != names.len() { return false; }
    for section in file.sections() {
        for (_, reloc) in section.relocations() {
            if let RelocationTarget::Symbol(id) = reloc.target() {
                let Ok(symbol) = file.symbol_by_index(id) else { return false };
                let Ok(name) = symbol.name_bytes() else { return false };
                if names.contains(name) { return false; }
            }
        }
    }
    true
}
pub(super) fn emit(
    program: &Program<'_>,
    release: bool,
    dump_ir: bool,
    target_cpu: super::TargetCpu,
    storage_elision:bool,
    jobs:usize,
    cache_root:Option<&std::path::Path>,
) -> Result<ObjectCode, Diagnostic> {
    emit_with_leaf_dce(program,release,dump_ir,target_cpu,storage_elision,jobs,cache_root,true)
}
fn emit_with_leaf_dce(
    program: &Program<'_>, release: bool, dump_ir: bool, target_cpu: super::TargetCpu,
    storage_elision:bool, jobs:usize, cache_root:Option<&std::path::Path>, leaf_dce:bool,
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
    let stencil_store=cache_root.and_then(|path|function_stencils::Store::open(path).ok());
    let function_cache_read_ms=if cache_root.is_some(){start.elapsed().as_secs_f64()*1000.0}else{0.0};
    let stencil=stencil_store.as_ref();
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
    let mut isa_builder=isa::lookup(HOST).map_err(|e|backend_error(program.root,e))?;
    for (feature,_) in target_cpu.features(){
        isa_builder.set(feature,"true").map_err(|e|backend_error(program.root,e))?;
    }
    let isa = isa_builder.finish(settings::Flags::new(flags))
        .map_err(|e| backend_error(program.root, e))?;
    let flags=isa.isa_flags();
    let native_fma=flags.iter().any(|f|f.name=="has_fma"&&f.as_bool()==Some(true));
    let native_ssse3=flags.iter().any(|f|f.name=="has_ssse3"&&f.as_bool()==Some(true));
    let native_sse42=flags.iter().any(|f|f.name=="has_sse42"&&f.as_bool()==Some(true));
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
    // The shared native closure already deduplicated immutable file blobs.
    // Declare each once before body emission so repeated uses retain no
    // second byte vector and produce only symbol + length descriptors.
    let mut assets = HashMap::with_capacity(program.assets.len());
    for (symbol, bytes) in &program.assets {
        let id = module.declare_data(symbol, Linkage::Local, false, false)
            .map_err(|e| backend_error(program.root, e))?;
        let mut contents = DataDescription::new();
        contents.set_align(1);
        contents.define(if bytes.is_empty() { vec![0].into() } else { bytes.as_ref().into() });
        module.define_data(id, &contents).map_err(|e| backend_error(program.root, e))?;
        assets.insert(symbol.clone(), id);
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
    let mut constant_tables = HashMap::new();
    let mut utf8_table = None;
    // Small modules and diagnostic dumps remain on the low-overhead path.
    // Bounded batches retain deterministic function definition order.
    let workers=jobs.max(1).min(std::thread::available_parallelism().map_or(1,usize::from));
    let workers=if !dump_ir && program.functions.len()>=128 {workers.min(16)}else{1};
    let mut pending=Vec::with_capacity(workers*32);
    let mut pending_cost=0usize;
    let mut used_workers=1;
    // Approximate IR volume budget, not a byte count. Oversized individual
    // bodies compile alone rather than accumulating many large contexts.
    const PENDING_IR_BUDGET:usize=65_536;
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
        parallel_codegen::one(&mut module,id,program.root,&mut context,stencil)?;
        codegen += start.elapsed();
        module.clear_context(&mut context);
    }
    let inline_leaves = small_inline::collect(program, release);
    let memory_leaves = memory_inline::collect(program, release);
    let projected_leaves = small_inline::collect_projected(program, release);
    let constructors = small_inline::collect_constructors(program, release);
    let fresh_returns = small_inline::fresh_returns(program);
    // Delay only inspected, independently verified leaf helpers. Everything
    // that can carry an externally visible identity stays on the initial work
    // list. Diagnostic IR dumps intentionally still show all bodies.
    let mut deferred = Vec::new();
    let mut work = Vec::with_capacity(program.functions.len());
    let mut referenced = std::collections::HashSet::new();
    if let Some(entry) = program.entry { referenced.insert(functions[&entry].id.as_u32()); }
    for methods in program.trait_tables.keys() {
        for target in methods { referenced.insert(functions[target].id.as_u32()); }
    }
    for function in &program.functions {
        let id = function.id;
        if explicit_extern(&function.signature) || prefixes.contains_key(&id) { continue; }
        let eligible = leaf_dce && release && !dump_ir && !program.instrument_trust
            && !ffi_export(&function.signature) && !explicit_extern(&function.signature)
            && !program.slot_providers.contains(&id) && !prefixes.contains_key(&id)
            && !referenced.contains(&functions[&id].id.as_u32()) && function.callees.is_empty()
            && (inline_leaves.contains_key(&id) || memory_leaves.contains_key(&id)
                || projected_leaves.contains_key(&id) || constructors.contains_key(&id));
        if eligible { deferred.push(function); } else { work.push(function); }
    }
    let mut at = 0;
    while at < work.len() {
        let function = work[at]; at += 1;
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
            assets: &assets,
            trait_tables: &trait_tables,
            string_literals: &mut string_literals,
            constant_tables: &mut constant_tables,
            utf8_table: &mut utf8_table,
            storage: Vec::new(),
            data_regions: HashMap::new(),
            frame_regions: HashMap::new(),
            virtual_regions: HashMap::new(),
            virtual_stack: super::virtual_stack_host(program),
            allocator: crate::ir::AllocatorMode::Heap,
            slot_layout: program.slot_layout(),
            instrument_trust: program.instrument_trust,
            release,
            storage_elision,
            native_fma,
            native_ssse3,
            inline_leaves: &inline_leaves,
            memory_leaves: &memory_leaves,
            projected_leaves: &projected_leaves,
            constructors: &constructors,
            inline_budget: 192,
            fresh_returns: &fresh_returns,
        };
        if let Some(simd) = program
            .strict_simd_add(function)
            .map_err(|diagnostic| *diagnostic)?
        {
            lower_strict_simd_add(&mut builder, simd, span, release)
                .map_err(|diagnostic| *diagnostic)?;
        } else if release && let Some(simd) = bitwise_lanes::auto_float_add(program, function) {
            lower_strict_simd_add(&mut builder, simd, span, release)
                .map_err(|diagnostic| *diagnostic)?;
        } else if release && let Some(plan)=record_map::eligible_history(program,function,&declaration.abi){
            record_map::lower_history(&mut builder,plan);
        } else if release && let Some(plan)=record_map::eligible(program,function,&declaration.abi){
            record_map::lower(&mut builder,plan,native_ssse3);
        } else if release && let Some(plan) = packed_prefix::eligible(program, function) {
            packed_prefix::lower(&mut builder, plan);
        } else if release && let Some(plan) = predicate_lanes::eligible(program, function) {
            predicate_lanes::lower(&mut builder, plan, native_sse42);
        } else if release && let Some(plan) = filter_lanes::eligible(program, function) {
            filter_lanes::lower(&mut builder, plan);
        } else if release && let Some(plan) = bitwise_lanes::eligible(program, function) {
            bitwise_lanes::lower(&mut builder, plan);
        } else if release && let Some(plan) = scalar_map::eligible(program, function, &declaration.abi) {
            scalar_map::lower(&mut builder, plan, &module);
        } else if release && let Some(width) = range_copy::eligible(program, function) {
            range_copy::lower(&mut builder, &module, width);
        } else {
            body.function(function, &declaration.abi)?;
        }
        builder.finalize(module.target_config());
        if !deferred.is_empty() {
            // Cranelift's Module::declare_func_in_func imports namespace 0
            // using the actual Module FuncId; includes address-taking too.
            for (_, name) in context.func.params.user_named_funcs().iter() {
                if name.namespace == 0 { referenced.insert(name.index); }
            }
        }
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
        if workers==1 {
            parallel_codegen::one(&mut module,declaration.id,span,&mut context,stencil)?;
        }else{
            let cost=context.func.dfg.num_insts().saturating_add(context.func.dfg.num_values());
            if !pending.is_empty() && pending_cost.saturating_add(cost)>PENDING_IR_BUDGET {
                used_workers=used_workers.max(parallel_codegen::define(&mut module,std::mem::take(&mut pending),workers,stencil)?);
                pending_cost=0;
            }
            if cost>PENDING_IR_BUDGET {
                parallel_codegen::one(&mut module,declaration.id,span,&mut context,stencil)?;
            }else{
                pending.push(parallel_codegen::Pending{
                    id:declaration.id,span,
                    function:std::mem::replace(&mut context.func,ir::Function::new()),
                });
                pending_cost+=cost;
                if pending.len()>=workers*32{
                    used_workers=used_workers.max(parallel_codegen::define(&mut module,std::mem::take(&mut pending),workers,stencil)?);
                    pending_cost=0;
                }
            }
        }
        codegen += start.elapsed();
        module.clear_context(&mut context);
        if at == work.len() && !deferred.is_empty() {
            // Newly discovered leaf references can themselves add references.
            // Process the entire reachable closure before dropping anything.
            deferred.retain(|f| {
                if referenced.contains(&functions[&f.id].id.as_u32()) { work.push(*f); false } else { true }
            });
        }
    }
    if !pending.is_empty(){
        let start=Instant::now();
        used_workers=used_workers.max(parallel_codegen::define(&mut module,pending,workers,stencil)?);
        codegen+=start.elapsed();
    }
    if let Some(entry) = program.entry {
        let start = Instant::now();
        let mut signature = module.make_signature();
        signature.returns.push(AbiParam::new(types::I32));
        let init = if program.uses_process_arguments() {
            signature.params.extend([AbiParam::new(types::I32), AbiParam::new(types::I64)]);
            let mut init_sig = module.make_signature();
            init_sig.params = signature.params.clone();
            Some(module.declare_function("hue_process_args_init", Linkage::Import, &init_sig)
                .map_err(|e| backend_error(program.root, e))?)
        } else { None };
        let main = module
            .declare_function("main", Linkage::Export, &signature)
            .map_err(|e| backend_error(program.root, e))?;
        context.func.signature = signature;
        context.func.name = ir::UserFuncName::user(0, main.as_u32());
        let entry = module.declare_func_in_func(functions[&entry].id, &mut context.func);
        let init = init.map(|id| module.declare_func_in_func(id, &mut context.func));
        {
            let mut builder = FunctionBuilder::new(&mut context.func, &mut builder_context);
            let first = builder.create_block();
            if init.is_some(){builder.append_block_params_for_function_params(first);}
            builder.switch_to_block(first);
            builder.seal_block(first);
            if let Some(init) = init {
                let params = builder.block_params(first).to_vec();
                builder.ins().call(init, &params);
            }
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
        parallel_codegen::one(&mut module,main,program.root,&mut context,stencil)?;
        codegen += start.elapsed();
    }
    let start = Instant::now();
    // The object module requires a definition even for an unused private
    // declaration. A zero-byte definition emits no executable body, and the
    // exact lowered-reference walk above excludes any callable use.
    if deferred.iter().any(|f| referenced.contains(&functions[&f.id].id.as_u32())) {
        return emit_with_leaf_dce(program,release,dump_ir,target_cpu,storage_elision,jobs,cache_root,false);
    }
    for function in &deferred {
        module.define_function_bytes(functions[&function.id].id, 1, &[], &[])
            .map_err(|e| backend_error(function.signature.declaration,e))?;
    }
    let bytes = module
        .finish()
        .emit()
        .map_err(|e| backend_error(program.root, e))?;
    if !deferred.is_empty() {
        let names:std::collections::HashSet<_>=deferred.iter().map(|f|function_symbol(f).as_bytes().to_vec()).collect();
        // Independently check emitted symbol relocations too. If a future
        // lowering path ever registers an unexpected reference, use ordinary
        // emission instead of risking a missing private body.
        if !leaf_dce_relocations_clear(&bytes,&names) {
            return emit_with_leaf_dce(program,release,dump_ir,target_cpu,storage_elision,jobs,cache_root,false);
        }
    }
    let object_ms=start.elapsed().as_secs_f64()*1000.0;
    let publish=Instant::now();
    if let Some(store)=stencil {let _=store.publish();}
    let (function_cache_hits,function_cache_misses)=stencil.map_or((0,0),function_stencils::Store::stats);
    let function_cache_publish_ms=if stencil.is_some(){publish.elapsed().as_secs_f64()*1000.0}else{0.0};
    Ok(ObjectCode {
        cache_hit: false,
        function_cache_hits,function_cache_misses,function_cache_read_ms,function_cache_publish_ms,
        codegen_workers: used_workers,
        bytes,
        ir: dump,
        lower_ms: lower.as_secs_f64() * 1000.0,
        codegen_ms: codegen.as_secs_f64() * 1000.0,
        object_ms,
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
    release: bool,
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
    let mut index = builder.ins().iconst(types::I64, 0);
    // Release: issue four independent packed loads/adds/stores per loop
    // branch. Development keeps the compact one-vector loop. Every group
    // is bounded by a rounded-down length; the remainder is scalar.
    let loops: &[(i64, i64, types::Type)] = if release {
        &[
            (4, 4, types::F32X4),
            (1, 4, types::F32X4),
            (1, 1, types::F32),
        ]
    } else {
        &[(1, 4, types::F32X4), (1, 1, types::F32)]
    };
    for &(groups, lanes, lane_type) in loops {
        let step = groups * lanes;
        let end = if step == 1 {
            len
        } else {
            builder.ins().band_imm_s(len, -step)
        };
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
        for group in 0..groups {
            let offset = (group * lanes * 4) as i32;
            let flags = MemFlagsData::new();
            let left = builder.ins().load(lane_type, flags, a_addr, offset);
            let right = builder.ins().load(lane_type, flags, b_addr, offset);
            let sum = builder.ins().fadd(left, right);
            builder.ins().store(flags, sum, output, offset);
        }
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
    RecordWords { head: Variable, tail: Option<(Variable, ir::Type)> },
    Stack(StackSlot),
    Incoming(Value),
    Constant(DataId),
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
    assets: &'a HashMap<String, DataId>,
    trait_tables: &'a HashMap<Vec<usize>, DataId>,
    string_literals: &'a mut HashMap<String, DataId>,
    constant_tables: &'a mut HashMap<(u64, Vec<u8>), DataId>,
    utf8_table: &'a mut Option<DataId>,
    storage: Vec<Storage>,
    data_regions: HashMap<usize, DataId>,
    frame_regions: HashMap<usize, StackSlot>,
    virtual_regions: HashMap<usize, StackSlot>,
    virtual_stack: bool,
    allocator: crate::ir::AllocatorMode,
    slot_layout: Option<super::plan::SlotLayout<'a>>,
    instrument_trust: bool,
    release: bool,
    storage_elision:bool,
    native_fma:bool,
    native_ssse3:bool,
    inline_leaves: &'a HashMap<usize, small_inline::Leaf<'a>>,
    memory_leaves: &'a HashMap<usize, memory_inline::Inline<'a>>,
    projected_leaves: &'a HashMap<usize, small_inline::ProjectedLeaf>,
    constructors: &'a HashMap<usize, small_inline::Constructor<'a>>,
    inline_budget: usize,
    fresh_returns: &'a std::collections::HashSet<usize>,
}

impl Body<'_, '_> {
    fn function(&mut self, function: &Function, abi: &Abi) -> Result<(), Diagnostic> {
        let scalar_arrays=if self.release && self.storage_elision && !self.instrument_trust {array_snapshots::rewrite(function)}else{None};
        let function=scalar_arrays.as_ref().unwrap_or(function);
        let projected=if self.release && self.storage_elision && !self.instrument_trust {record_snapshots::rewrite(function)}else{None};
        let function=projected.as_ref().unwrap_or(function);
        let addressed = layout::addressed_locals(function);
        let mut constant_tables=if self.release && self.storage_elision && !self.instrument_trust {constant_tables::collect(function)}else{HashMap::new()};
        let packed = if self.release && self.storage_elision && !self.instrument_trust { record_snapshots::packed_copies(function) } else { Vec::new() };
        let fused=if self.release && self.storage_elision && !self.instrument_trust && self.has_native_fma(){fused_slice::plan(function)}else{HashMap::new()};
        let eliminated=fused.values().flat_map(|plan|plan.locals).collect::<std::collections::HashSet<_>>();
        let literal_return = if matches!(abi.result, AbiValue::Indirect(_)) {
            if self.fresh_returns.contains(&function.id) {
                small_inline::fresh_literal_return(function)
            } else if self.release && self.storage_elision && !self.instrument_trust
                && !abi.returns_address() && Self::wide_vector(&function.signature.ret)
            {
                // Internal wide SIMD results always receive a private caller
                // temporary; no existing storage can alias that fresh destination.
                small_inline::fresh_simd_return(function)
            } else {
                None
            }
        } else {
            None
        };
        for (id, local) in function.locals.iter().enumerate() {
            if eliminated.contains(&id) || literal_return.is_some_and(|(slot, _)| slot == id) {
                // Only the hidden caller-supplied result slot is needed.
                self.storage.push(Storage::Unit);
            } else if let Some(table)=constant_tables.remove(&id) {
                let key=(table.alignment,table.bytes);
                let data=if let Some(&existing)=self.constant_tables.get(&key){ existing }else{
                    let data=self.module.declare_anonymous_data(false,false).map_err(|e|backend_error(local.span,e))?;
                    let mut contents=DataDescription::new();contents.set_align(key.0);contents.define(key.1.clone().into());
                    self.module.define_data(data,&contents).map_err(|e|backend_error(local.span,e))?;
                    self.constant_tables.insert(key,data);data
                };
                self.storage.push(Storage::Constant(data));
            } else if matches!(abi.params.get(id), Some(AbiValue::Indirect(_))) {
                // Replaced by the caller's private by-value copy in the entry block.
                self.storage.push(Storage::Unit);
            } else if !addressed[id] && packed.get(id).copied().unwrap_or(false) {
                let size = layout(&local.ty,local.span)?.size;
                let head = self.builder.declare_var(types::I64);
                let tail = match size {
                    8 => None,
                    12 => Some((self.builder.declare_var(types::I32),types::I32)),
                    16 => Some((self.builder.declare_var(types::I64),types::I64)),
                    _ => unreachable!("exact packed snapshot layout"),
                };
                self.storage.push(Storage::RecordWords {head,tail});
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
        if self.virtual_stack {
            let (frames,virtuals)=super::data_stack_placements(function,true);
            let colors=if self.release && self.storage_elision && !self.instrument_trust {
                super::frame_reuse::colors(function,&frames)
            } else {std::collections::BTreeMap::new()};
            for id in frames {
                let local=&function.locals[id];
                let Type::DataArray(item,capacity)=&local.ty else{unreachable!()};
                let storage=layout::data_stack_region(layout(item,local.span)?,*capacity,local.span)?;
                let slot=if let Some(&rep)=colors.get(&id){
                    *self.frame_regions.get(&rep).expect("earlier equal-layout frame representative")
                }else{self.stack_slot(storage)};
                self.frame_regions.insert(id,slot);
            }
            for id in virtuals {
                {
                    let slot = self.stack_slot(Layout { size: 56, align: 8 });
                    self.virtual_regions.insert(id, slot);
                    let addr = self.stack_address(slot);
                    let zero = self.builder.ins().iconst(types::I64, 0);
                    for offset in (0..56).step_by(8) { self.store(zero, addr, offset); }
                }
            }
        }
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
        if let (Some(dest), Some((_, value))) = (return_address, literal_return) {
            let initialized = self.value_into_fresh(value, dest)?;
            debug_assert!(initialized);
            if abi.returns_address() {
                self.builder.ins().return_(&[dest]);
            } else {
                self.builder.ins().return_(&[]);
            }
            self.builder.seal_all_blocks();
            return Ok(());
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
            let mut instruction_index=0;
            while instruction_index<block.instructions.len(){
                if let Some(plan)=fused.get(&(id,instruction_index)){
                    self.lower_fma_slice(plan)?;
                    instruction_index+=5;
                }else{
                    let instruction=&block.instructions[instruction_index];
                    self.instruction(&instruction.kind,function,instruction.span)?;
                    instruction_index+=1;
                }
            }
            match &block.end {
                Terminator::Goto(next) => {
                    self.builder.ins().jump(blocks[*next], &[]);
                    pending.push(*next);
                }
                Terminator::Branch { condition, yes, no } => {
                    if self.virtual_stack && let Some(fill)=super::bulk_stack::recognize(function,id)
                        && matches!(fill.array.kind,E::Local(local) if self.virtual_regions.contains_key(&local)) {
                        self.lower_virtual_byte_fill(&fill,blocks[fill.exit])?;
                        pending.push(fill.exit);
                        continue;
                    }
                    if self.release && !self.instrument_trust && return_address.is_none() && matches!(abi.result,AbiValue::Scalar(_))
                        && let Some((left,right)) = unsigned_sub_return_select(function,condition,*yes,*no)
                    {
                        let x=self.scalar_value(left)?;
                        let cap=self.scalar_value(right)?;
                        let below=self.builder.ins().icmp(IntCC::UnsignedLessThan,x,cap);
                        let diff=self.builder.ins().isub(x,cap);
                        let result=self.builder.ins().select(below,x,diff);
                        self.builder.ins().return_(&[result]);
                        continue;
                    }
                    self.branch_condition(condition, blocks[*yes], blocks[*no])?;
                    pending.extend([*no, *yes]);
                }
                Terminator::Return(expr) => {
                    if let Some(dest) = return_address
                        && self.fresh_returns.contains(&function.id)
                        && self.value_into_fresh(expr, dest)?
                    {
                        if abi.returns_address() {
                            self.builder.ins().return_(&[dest]);
                        } else {
                            self.builder.ins().return_(&[]);
                        }
                        continue;
                    }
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
                        (NativeValue::HeapArray(fields), Some(dest)) => {
                            for (offset,value) in [0,8,16].into_iter().zip(fields) {self.store(value,dest,offset);}
                            self.builder.ins().return_(&[]);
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

    // A conditional terminator consumes the boolean immediately. Lower its
    // short-circuit tree directly to the two destination blocks instead of
    // computing boolean phi nodes and branching on the merged result. The RHS
    // remains conditional; no reads, arithmetic, FFI calls or effects are
    // speculated across a guard. Value-producing boolean expressions retain
    // the ordinary lowering.
    fn branch_condition(&mut self, condition: &Expr, yes: Block, no: Block) -> Result<(), Diagnostic> {
        match &condition.kind {
            E::Binary(BinOp::And, left, right) => {
                let rhs = self.builder.create_block();
                self.branch_condition(left, rhs, no)?;
                self.builder.switch_to_block(rhs);
                self.builder.seal_block(rhs);
                self.branch_condition(right, yes, no)
            }
            E::Binary(BinOp::Or, left, right) => {
                let rhs = self.builder.create_block();
                self.branch_condition(left, yes, rhs)?;
                self.builder.switch_to_block(rhs);
                self.builder.seal_block(rhs);
                self.branch_condition(right, yes, no)
            }
            E::Not(value) => self.branch_condition(value, no, yes),
            _ => {
                let value = self.scalar_value(condition)?;
                self.builder.ins().brif(value, yes, &[], no, &[]);
                Ok(())
            }
        }
    }

    fn instruction(
        &mut self,
        instr: &I,
        function: &Function,
        span: Span,
    ) -> Result<(), Diagnostic> {
        match instr {
            I::Live(id, Some(value)) => {
                if matches!(self.storage[*id],Storage::Constant(_)){return Ok(());}
                if let Storage::RecordWords {head,tail} = self.storage[*id] {
                    let place = self.place(value)?;
                    let address = self.address(place,value.span)?;
                    let first = self.load(types::I64,address,0);
                    self.builder.def_var(head,first);
                    if let Some((var,ty))=tail {
                        let loaded=self.load(ty,address,8);
                        self.builder.def_var(var,loaded);
                    }
                    return Ok(());
                }
                // A lexical initializer has a new, not-yet-observable destination.
                // Never forward a result into an ordinary assignment or a pointer.
                if *id >= function.signature.params.len()
                    && matches!(self.storage[*id], Storage::Stack(_))
                    && (small_inline::plain_aggregate(&value.ty) || Self::wide_vector(&value.ty))
                {
                    let dest = self.address(Place::Local(*id), span)?;
                    if self.value_into_fresh(value, dest)? {
                        return Ok(());
                    }
                }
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
                if *op == AssignOp::Set && let E::Local(id) = value.kind && let Storage::RecordWords {head,tail} = self.storage[id] {
                    let address = self.address(destination,place.span)?;
                    let first=self.builder.use_var(head);
                    let last=tail.map(|(var,_)|self.builder.use_var(var));
                    self.store(first,address,0);
                    if let Some(last)=last {self.store(last,address,8);}
                    return Ok(());
                }
                if place.owner_unbox(*op,value) {
                    let E::Deref(boxed)=&value.kind else{unreachable!()};
                    let pointer=self.scalar_value(boxed)?;
                    let payload=self.read(Place::Address(pointer),&place.ty,span)?;
                    self.write(destination,&place.ty,payload,span)?;
                    self.drop_owner(pointer,span)?;
                    return Ok(());
                }
                if place.owner_projection_replace(*op,value) {
                    let replacement=self.value(value)?;
                    let old=self.read(destination,&place.ty,span)?;
                    self.drop_owned_value(old,&place.ty,span)?;
                    self.write(destination,&place.ty,replacement,span)?;
                    return Ok(());
                }
                if place.ty.needs_drop() && !place.owner_refill(*op, value) {
                    return Err(unsupported(span, "assignment to an owning value"));
                }
                // A complete unpadded scalar record can be assigned without an
                // aggregate temporary. Evaluate every RHS field in original
                // order before writing any destination byte (including aliases).
                if self.release && self.storage_elision && !self.instrument_trust
                    && *op == AssignOp::Set && self.store_scalar_record(destination, &place.ty, value)?
                { return Ok(()); }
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
            I::End(id) if self.virtual_regions.contains_key(id) => {
                self.end_virtual_data_array(*id, span)?;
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

    fn store_scalar_record(&mut self, destination: Place, ty: &Type, value: &Expr) -> Result<bool, Diagnostic> {
        let (Type::Record(record), E::Record(fields))=(ty,&value.kind) else {return Ok(false);};
        if value.ty != *ty || !ty.is_copy() || !record.invariants.is_empty()
            || record.enum_payloads.is_some() || record.enum_variant.is_some()
            || !(1..=8).contains(&record.fields.len()) || fields.len()!=record.fields.len()
        {return Ok(false);}
        let mut offsets=[0u32;8];
        let mut size=0u32;
        for (i, field) in record.fields.iter().enumerate() {
            if !matches!(field.ty,Type::Int(_)|Type::Bool|Type::Char|Type::CFloat(32|64)) {return Ok(false);}
            let Some(native)=scalar(&field.ty) else {return Ok(false);};
            let Ok(offset)=layout::field_offset(ty,i,value.span) else {return Ok(false);};
            if offset!=size {return Ok(false);}
            offsets[i]=offset;
            size+=native.bytes();
        }
        if !layout(ty,value.span).is_ok_and(|l|l.size==size) {return Ok(false);}
        let mut seen=[false;8];
        for (index,field) in fields {
            if *index>=record.fields.len() || seen[*index] || field.ty!=record.fields[*index].ty {return Ok(false);}
            seen[*index]=true;
        }
        let mut evaluated=[None;8];
        for (ordinal,(index,field)) in fields.iter().enumerate() {
            evaluated[ordinal]=Some((offsets[*index] as i32,self.scalar_value(field)?));
        }
        let address=self.address(destination,value.span)?;
        for (offset,scalar) in evaluated.into_iter().flatten() {self.store(scalar,address,offset);}
        Ok(true)
    }

    fn clear_owner(&mut self, place: Place, ty: &Type, span: Span) -> Result<(), Diagnostic> {
        if let Type::Record(record) = ty {
            let base = self.address(place, span)?;
            if record.enum_payloads.is_some() {
                let tag_ty=scalar(&record.fields[0].ty).ok_or_else(||unsupported(span,"enum discriminant layout"))?;
                let zero=self.builder.ins().iconst(tag_ty,0);
                self.store(zero,base,0);
            }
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
        if let Some(payload) = ty.boxed_payload().or_else(|| ty.optional_boxed_payload())
            && payload.needs_drop() {
            let pointer = value.scalar(span)?;
            let release = self.builder.create_block();
            let done = self.builder.create_block();
            let live = self.builder.ins().icmp_imm_u(IntCC::NotEqual, pointer, 0);
            self.builder.ins().brif(live, release, &[], done, &[]);
            self.builder.switch_to_block(release);
            self.builder.seal_block(release);
            let nested = self.read(Place::Address(pointer), payload, span)?;
            self.drop_owned_value(nested, payload, span)?;
            self.heap_call(false, pointer, None, span)?;
            self.builder.ins().jump(done, &[]);
            self.builder.switch_to_block(done);
            self.builder.seal_block(done);
            return Ok(());
        }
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
                if let Some(variants)=&record.enum_payloads {
                    let tag_ty=scalar(&record.fields[0].ty).ok_or_else(||unsupported(span,"enum discriminant layout"))?;
                    let tag=self.load(tag_ty,base,0);
                    for (index,field) in variants.iter().enumerate() {
                        let Some(field)=*field else {continue;};
                        let payload=&record.fields[field].ty;
                        if !payload.needs_drop(){continue;}
                        let release=self.builder.create_block();
                        let done=self.builder.create_block();
                        let matches=self.builder.ins().icmp_imm_u(IntCC::Equal,tag,index as i64);
                        self.builder.ins().brif(matches,release,&[],done,&[]);
                        self.builder.switch_to_block(release);
                        self.builder.seal_block(release);
                        let address=self.offset(base,layout::field_offset(ty,field,span)?);
                        let value=self.read(Place::Address(address),payload,span)?;
                        self.drop_owned_value(value,payload,span)?;
                        self.builder.ins().jump(done,&[]);
                        self.builder.switch_to_block(done);
                        self.builder.seal_block(done);
                    }
                    return Ok(());
                }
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
            if initializer.ty.needs_drop() {
                self.drop_owned_value(value, &initializer.ty, span)?;
            }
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
        let failure = if initializer.ty.needs_drop() { self.builder.create_block() } else { join };
        self.builder.ins().brif(present, initialize, &[], failure, &[]);
        self.builder.switch_to_block(initialize);
        self.builder.seal_block(initialize);
        self.write(Place::Address(pointer), &initializer.ty, value, span)?;
        self.builder.ins().jump(join, &[]);
        if initializer.ty.needs_drop() {
            self.builder.switch_to_block(failure);
            self.builder.seal_block(failure);
            self.drop_owned_value(value, &initializer.ty, span)?;
            self.builder.ins().jump(join, &[]);
        }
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
                Storage::Constant(data) => {
                    let symbol=self.module.declare_data_in_func(data,self.builder.func);
                    Ok(self.builder.ins().symbol_value(types::I64,symbol))
                }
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
            E::Inner(base) => {
                let parent = self.place(base)?;
                let address = self.address(parent, base.span)?;
                let offset = if base.ty.optional_boxed_payload().is_some() { 0 } else { layout::payload_offset(&expr.ty, expr.span)? };
                Ok(Place::Address(self.offset(address, offset)))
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
                Storage::RecordWords {..} => return Err(unsupported(span,"packed snapshot requires proved field or direct store use")),
                Storage::Stack(_) | Storage::Incoming(_) | Storage::Constant(_) => {}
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
            // Cranelift's generic small-copy helper falls back to a libcall at
            // the size of common owning record/Option descriptors. Keep a
            // bounded snapshot entirely in registers on the x86-64 release
            // backend. Read *every* byte before the first store, so this is
            // also valid when the two ranges overlap. No aligned assumption,
            // rounded-up access, or write outside the exact object extent.
            if self.release && self.storage_elision && !self.instrument_trust
                && (32..=128).contains(&layout.size)
            {
                let mut offset = 0u32;
                let mut words = Vec::with_capacity(8);
                for (ty, width) in [(types::I8X16,16u32),(types::I64,8),(types::I32,4),(types::I16,2),(types::I8,1)] {
                    while layout.size-offset>=width {
                        let word=self.load(ty,source,offset as i32);
                        words.push((word,offset));
                        offset+=width;
                    }
                }
                debug_assert_eq!(offset,layout.size);
                for (word,offset) in words {self.store(word,destination,offset as i32);}
                return;
            }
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

    // A fresh, pointer-free Copy destination may be initialized in place.
    // Existing storage keeps the normal memmove/snapshot semantics.
    fn value_into_fresh(&mut self, expr: &Expr, destination: Value) -> Result<bool, Diagnostic> {
        // SIMD lexical initializers have a fresh nonobservable slot just like
        // aggregate literals. Write payload and its exact padding directly.
        if Self::wide_vector(&expr.ty) {
            use crate::ir::SimdOp;
            let shape=layout(&expr.ty,expr.span)?;
            let payload=Self::simd_payload(&expr.ty,expr.span)?;
            match &expr.kind{
                E::Simd(SimdOp::FromSlice,args)=>{
                    let NativeValue::Pair(source,_)=self.value(&args[0])? else{return Err(unsupported(expr.span,"invalid SIMD load"));};
                    self.simd_copy_payload(destination,source,&expr.ty,expr.span)?;
                }
                E::Simd(SimdOp::Splat,args)=>{
                    let value=self.scalar_value(&args[0])?;
                    let lane=Self::simd_tail_type(&expr.ty,expr.span)?;
                    let full=payload/16*16;
                    if full>0{
                        let chunk=Self::vector_chunk_type(&expr.ty,expr.span)?;
                        let packed=self.builder.ins().splat(chunk,value);
                        for offset in (0..full).step_by(16){self.store(packed,destination,offset as i32);}
                    }
                    for offset in (full..payload).step_by(lane.bytes() as usize){self.store(value,destination,offset as i32);}
                }
                E::Simd(SimdOp::FloatMulAdd,args) if self.has_native_fma()=>{
                    self.simd_fma_into(args,expr,destination)?;
                    return Ok(true);
                }
                _=>return Ok(false),
            }
            self.simd_clear_padding(destination,payload,shape);
            return Ok(true);
        }
        if !small_inline::plain_aggregate(&expr.ty) {
            return Ok(false);
        }
        match &expr.kind {
            E::Record(fields) => {
                for (id, field) in fields {
                    let offset = layout::field_offset(&expr.ty, *id, expr.span)?;
                    let addr = self.offset(destination, offset);
                    if !self.value_into_fresh(field, addr)? {
                        let value = self.value(field)?;
                        self.write(Place::Address(addr), &field.ty, value, field.span)?;
                    }
                }
                Ok(true)
            }
            E::Array(elements) => {
                for (id, element) in elements.iter().enumerate() {
                    let offset = layout(&element.ty, element.span)?.size * id as u32;
                    let addr = self.offset(destination, offset);
                    if !self.value_into_fresh(element, addr)? {
                        let value = self.value(element)?;
                        self.write(Place::Address(addr), &element.ty, value, element.span)?;
                    }
                }
                Ok(true)
            }
            E::Call(id, args, _, types) if types.is_empty() && self.fresh_returns.contains(id) => {
                let Some(function) = self.functions.get(id) else {
                    return Ok(false);
                };
                if !matches!(function.abi.result, AbiValue::Indirect(_))
                    || !function.trust_checks.is_empty()
                    || function.prefix_stride.is_some()
                {
                    return Ok(false);
                }
                let callee = self
                    .module
                    .declare_func_in_func(function.id, self.builder.func);
                self.call_with_result(
                    CallTarget::Direct(callee),
                    &function.abi,
                    None,
                    args,
                    expr.span,
                    None,
                    Some(destination),
                )?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    fn scalar_value(&mut self, expr: &Expr) -> Result<Value, Diagnostic> {
        self.value(expr)?.scalar(expr.span)
    }

    fn value(&mut self, expr: &Expr) -> Result<NativeValue, Diagnostic> {
        // Keep recursive scalar expressions and calls off the larger stack
        // frame used to construct aggregate and ownership values.
        match &expr.kind {
            E::EnumRetype(inner) => {
                let (Type::Record(a),Type::Record(b))=(&inner.ty,&expr.ty) else{return Err(unsupported(expr.span,"enum refinement layout"));};
                if !a.same_enum_representation(b)
                    ||if inner.ty.needs_drop(){!crate::verify::can_transfer_owner(&inner.ty)||!crate::verify::can_transfer_owner(&expr.ty)}
                        else{!inner.ty.is_copy()||!expr.ty.is_copy()}{
                    return Err(unsupported(expr.span,"enum refinement layout"));
                }
                self.value(inner)
            }
            E::Field(base, field) if matches!(base.kind, E::Local(id) if matches!(self.storage[id], Storage::RecordWords {..})) => {
                let E::Local(id) = base.kind else { unreachable!() };
                let Storage::RecordWords {head,tail} = self.storage[id] else { unreachable!() };
                let offset = layout::field_offset(&base.ty,*field,expr.span)?;
                let ty = scalar(&expr.ty).ok_or_else(||unsupported(expr.span,"packed snapshot field is not scalar"))?;
                let (var,word_ty)=if offset<8 {(head,types::I64)}else{tail.expect("field occupies exact tail")};
                let word=self.builder.use_var(var);
                let shifted = if offset%8==0 {word} else {self.builder.ins().ushr_imm_u(word,i64::from((offset%8)*8))};
                let bits=if ty.bytes()==word_ty.bytes() {shifted} else {let integer=ir::Type::int((ty.bytes()*8) as u16).expect("scalar word field");self.builder.ins().ireduce(integer,shifted)};
                let value=if ty.is_float(){self.builder.ins().bitcast(ty,MemFlagsData::new(),bits)}else{bits};
                Ok(NativeValue::Scalar(value))
            }
            E::Binary(op, left, right) => self.binary(*op, left, right, expr),
            E::Call(id, args, _, types) if types.is_empty() => {
                if let Some(leaf) = self.inline_leaves.get(id).copied()
                    && leaf.cost <= self.inline_budget
                {
                    self.inline_budget -= leaf.cost;
                    // The caller's arguments are evaluated exactly once, left
                    // to right, before changing the local SSA environment.
                    let mut params = Vec::with_capacity(args.len());
                    for arg in args {
                        let value = self.scalar_value(arg)?;
                        let ty = self.builder.func.dfg.value_type(value);
                        let var = self.builder.declare_var(ty);
                        self.builder.def_var(var, value);
                        params.push(Storage::Scalar(var));
                    }
                    if let Some(body) = leaf.body {
                        for local in &body.locals[args.len()..] {
                            let ty = scalar(&local.ty).ok_or_else(|| {
                                unsupported(expr.span, "invalid scalar inline local")
                            })?;
                            params.push(Storage::Scalar(self.builder.declare_var(ty)));
                        }
                    }
                    let previous = std::mem::replace(&mut self.storage, params);
                    let result = (|| {
                        if let Some(body) = leaf.body {
                            for instr in &body.blocks[0].instructions {
                                self.instruction(&instr.kind, body, instr.span)?;
                            }
                        }
                        self.value(leaf.expr)
                    })();
                    self.storage = previous;
                    return result;
                }
                if let Some(leaf) = self.projected_leaves.get(id)
                    && leaf.cost <= self.inline_budget
                {
                    self.inline_budget -= leaf.cost;
                    return self.projected_call(args, leaf, expr.span);
                }
                if let Some(leaf) = self.memory_leaves.get(id).copied()
                    && leaf.cost <= self.inline_budget
                {
                    self.inline_budget -= leaf.cost;
                    return self.inline_memory_call(args, leaf, expr.span);
                }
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

    fn projected_call(
        &mut self,
        args: &[Expr],
        leaf: &small_inline::ProjectedLeaf,
        span: Span,
    ) -> Result<NativeValue, Diagnostic> {
        // Evaluate each argument once and snapshot its demanded scalar fields
        // before the next argument runs. No lvalue is borrowed across a call.
        let mut params = vec![Storage::Unit; leaf.inputs.len()];
        for (index, arg) in args.iter().enumerate() {
            if self.fuse_projected_constructor(arg, index, leaf, &mut params)? {
                continue;
            }
            let value = self.value(arg)?;
            for (slot, input) in leaf
                .inputs
                .iter()
                .enumerate()
                .filter(|(_, i)| i.argument == index)
            {
                let ty = scalar(&input.ty)
                    .ok_or_else(|| unsupported(span, "invalid projected scalar"))?;
                let value = match value {
                    NativeValue::Scalar(value) => value,
                    NativeValue::Aggregate(address) => self.load(ty, address, input.offset),
                    _ => return Err(unsupported(span, "invalid projected argument")),
                };
                let var = self.builder.declare_var(ty);
                self.builder.def_var(var, value);
                params[slot] = Storage::Scalar(var);
            }
        }
        let previous = std::mem::replace(&mut self.storage, params);
        let result = self.value(&leaf.expr);
        self.storage = previous;
        result
    }

    fn fuse_projected_constructor(
        &mut self,
        arg: &Expr,
        argument: usize,
        leaf: &small_inline::ProjectedLeaf,
        outputs: &mut [Storage],
    ) -> Result<bool, Diagnostic> {
        let E::Call(id, args, _, types) = &arg.kind else {
            return Ok(false);
        };
        if !types.is_empty() {
            return Ok(false);
        }
        let Some(ctor) = self.constructors.get(id) else {
            return Ok(false);
        };
        if args.len() != ctor.params {
            return Ok(false);
        }
        let mut selected = Vec::new();
        let mut cost = 0;
        for (slot, input) in leaf
            .inputs
            .iter()
            .enumerate()
            .filter(|(_, i)| i.argument == argument)
        {
            let Ok(index) = ctor
                .fields
                .binary_search_by_key(&input.offset, |field| field.offset)
            else {
                return Ok(false);
            };
            let field = &ctor.fields[index];
            if field.expr.ty != input.ty {
                return Ok(false);
            }
            cost += field.cost;
            selected.push((slot, field.expr));
        }
        if cost > self.inline_budget {
            return Ok(false);
        }
        self.inline_budget -= cost;
        // Evaluate every constructor argument, including unused ones, before
        // switching to its parameter scope. The selected fields are all pure
        // and total, so unused fields do not need to execute at all.
        let mut inputs = Vec::with_capacity(args.len());
        for arg in args {
            let value = self.scalar_value(arg)?;
            let ty = self.builder.func.dfg.value_type(value);
            let var = self.builder.declare_var(ty);
            self.builder.def_var(var, value);
            inputs.push(Storage::Scalar(var));
        }
        let caller = std::mem::replace(&mut self.storage, inputs);
        let result = (|| -> Result<(), Diagnostic> {
            for (slot, expr) in selected {
                let value = self.scalar_value(expr)?;
                let ty = self.builder.func.dfg.value_type(value);
                let var = self.builder.declare_var(ty);
                self.builder.def_var(var, value);
                outputs[slot] = Storage::Scalar(var);
            }
            Ok(())
        })();
        self.storage = caller;
        result?;
        Ok(true)
    }

    fn wide_vector(ty: &Type) -> bool {
        matches!(ty, Type::Simd(lane, count) | Type::SimdMask(lane, count)
            if Type::simd_bytes(lane, *count).is_some_and(|size| size != 16))
    }

    fn vector_chunk_type(ty: &Type, span: Span) -> Result<ir::Type, Diagnostic> {
        let (lane, mask) = match ty {
            Type::Simd(lane, _) => (lane, false),
            Type::SimdMask(lane, _) => (lane, true),
            _ => return Err(unsupported(span, "expected vector or mask")),
        };
        let bytes = layout(lane, span)?.size;
        let count = 16 / bytes as usize;
        let chunk = if mask {
            Type::SimdMask(lane.clone(), count)
        } else {
            Type::Simd(lane.clone(), count)
        };
        scalar(&chunk).ok_or_else(|| unsupported(span, "invalid SIMD chunk"))
    }

    fn simd_payload(ty: &Type, span: Span) -> Result<u32, Diagnostic> {
        match ty {
            Type::Simd(lane, n) | Type::SimdMask(lane, n) => {
                Type::simd_bytes(lane, *n).map(|size| size as u32)
            }
            _ => None,
        }
        .ok_or_else(|| unsupported(span, "invalid SIMD payload"))
    }

    fn simd_tail_type(ty: &Type, span: Span) -> Result<ir::Type, Diagnostic> {
        match ty {
            Type::Simd(lane, _) => scalar(lane),
            Type::SimdMask(lane, _) => {
                let bits = match &**lane {
                    Type::CFloat(bits) => *bits,
                    Type::Int(int) => int.bits,
                    _ => return Err(unsupported(span, "invalid SIMD mask lane")),
                };
                ir::Type::int(u16::from(bits))
            }
            _ => None,
        }
        .ok_or_else(|| unsupported(span, "invalid SIMD tail"))
    }

    fn simd_clear_padding(&mut self, dest: Value, payload: u32, shape: Layout) {
        if payload < shape.size {
            let zero = self.builder.ins().iconst(types::I8, 0);
            for offset in payload..shape.size {
                self.store(zero, dest, offset as i32);
            }
        }
    }

    fn simd_copy_payload(
        &mut self,
        dest: Value,
        source: Value,
        ty: &Type,
        span: Span,
    ) -> Result<(), Diagnostic> {
        let payload = Self::simd_payload(ty, span)?;
        let full = payload / 16 * 16;
        let packed = Self::vector_chunk_type(ty, span)?;
        let tail = Self::simd_tail_type(ty, span)?;
        for offset in (0..full)
            .step_by(16)
            .chain((full..payload).step_by(tail.bytes() as usize))
        {
            let t = if offset < full { packed } else { tail };
            let lane = self.load(t, source, offset as i32);
            self.store(lane, dest, offset as i32);
        }
        Ok(())
    }

    fn simd_snapshot(&mut self, expr: &Expr) -> Result<Value, Diagnostic> {
        let source = self.value(expr)?.address(expr.span)?;
        let shape = layout(&expr.ty, expr.span)?;
        let dest = self.temporary(shape);
        self.copy(dest, source, shape, true);
        Ok(dest)
    }

    fn lower_fma_slice(&mut self,plan:&fused_slice::FmaSlice<'_>)->Result<(),Diagnostic>{
        let span=plan.base.span;
        let NativeValue::Pair(data,_)=self.value(plan.base)? else{return Err(unsupported(span,"fused SIMD slice requires a view"));};
        let multiplier=self.scalar_value(plan.multiplier)?;
        let addend=self.scalar_value(plan.addend)?;
        let payload=Self::simd_payload(plan.vector,span)?;
        let tail=Self::simd_tail_type(plan.vector,span)?;
        let full=payload/16*16;
        if full>0{
            let chunk=Self::vector_chunk_type(plan.vector,span)?;
            let m=self.builder.ins().splat(chunk,multiplier);
            let b=self.builder.ins().splat(chunk,addend);
            for offset in (0..full).step_by(16){
                let a=self.load(chunk,data,offset as i32);
                let result=self.builder.ins().fma(a,m,b);
                self.store(result,data,offset as i32);
            }
        }
        for offset in (full..payload).step_by(tail.bytes() as usize){
            let a=self.load(tail,data,offset as i32);
            let result=self.builder.ins().fma(a,multiplier,addend);
            self.store(result,data,offset as i32);
        }
        Ok(())
    }

    fn has_native_fma(&self)->bool{
        self.native_fma
    }

    fn simd_read_buffer(&mut self,expr:&Expr,later:&[Expr])->Result<Value,Diagnostic>{
        // Capturing an address instead of a by-value buffer is valid only
        // when later operands cannot change or invalidate that backing.
        if Self::wide_vector(&expr.ty) && !later.iter().any(super::has_effect){
            self.value(expr)?.address(expr.span)
        }else{
            self.simd_buffer(expr)
        }
    }

    fn simd_fma_into(&mut self,args:&[Expr],expr:&Expr,dest:Value)->Result<(),Diagnostic>{
        let span=expr.span;
        let lane=Self::simd_tail_type(&expr.ty,span)?;
        let a=self.simd_read_buffer(&args[0],&args[1..])?;
        let b=self.simd_read_buffer(&args[1],&args[2..])?;
        let c=self.simd_read_buffer(&args[2],&[])?;
        let shape=layout(&expr.ty,span)?;
        let payload=Self::simd_payload(&expr.ty,span)?;
        let chunk=Self::vector_chunk_type(&expr.ty,span)?;
        let full=payload/16*16;
        for offset in (0..full).step_by(16){
            let x=self.load(chunk,a,offset as i32);
            let y=self.load(chunk,b,offset as i32);
            let z=self.load(chunk,c,offset as i32);
            let fused=self.builder.ins().fma(x,y,z);
            self.store(fused,dest,offset as i32);
        }
        for offset in (full..payload).step_by(lane.bytes() as usize){
            let x=self.load(lane,a,offset as i32);
            let y=self.load(lane,b,offset as i32);
            let z=self.load(lane,c,offset as i32);
            let fused=self.builder.ins().fma(x,y,z);
            self.store(fused,dest,offset as i32);
        }
        self.simd_clear_padding(dest,payload,shape);
        Ok(())
    }

    fn simd_buffer(&mut self, expr: &Expr) -> Result<Value, Diagnostic> {
        if Self::wide_vector(&expr.ty) {
            self.simd_snapshot(expr)
        } else {
            let value = self.scalar_value(expr)?;
            let dest = self.temporary(layout(&expr.ty, expr.span)?);
            self.store(value, dest, 0);
            Ok(dest)
        }
    }

    fn simd_guarded_memory(
        &mut self,
        op: crate::ir::SimdOp,
        args: &[Expr],
        expr: &Expr,
    ) -> Result<NativeValue, Diagnostic> {
        use crate::ir::SimdOp;
        let span = expr.span;
        let indexed = matches!(
            op,
            SimdOp::GatherOr
                | SimdOp::GatherOrDefault
                | SimdOp::GatherSelect
                | SimdOp::GatherSelectProven
                | SimdOp::GatherProven
                | SimdOp::Scatter
                | SimdOp::ScatterSelect
                | SimdOp::ScatterProven
                | SimdOp::ScatterSelectProven
        );
        let proven = matches!(
            op,
            SimdOp::GatherProven
                | SimdOp::ScatterProven
                | SimdOp::GatherSelectProven
                | SimdOp::ScatterSelectProven
                | SimdOp::LoadSelectProven
                | SimdOp::StoreSelectProven
        );
        let writing = matches!(
            op,
            SimdOp::StoreSelect
                | SimdOp::StoreSelectProven
                | SimdOp::Scatter
                | SimdOp::ScatterSelect
                | SimdOp::ScatterProven
                | SimdOp::ScatterSelectProven
        );
        let vector_ty = if writing { &args[0].ty } else { &expr.ty };
        let Type::Simd(_, n) = vector_ty else {
            return Err(unsupported(span, "invalid checked SIMD shape"));
        };
        let shape = layout(vector_ty, span)?;
        let tail = Self::simd_tail_type(vector_ty, span)?;
        let source = if writing {
            Some(self.simd_buffer(&args[0])?)
        } else {
            None
        };
        let NativeValue::Pair(data, len) = self.value(&args[usize::from(writing)])? else {
            return Err(unsupported(span, "checked SIMD requires a slice"));
        };
        let mask_expr = match op {
            SimdOp::LoadSelect
            | SimdOp::LoadSelectProven
            | SimdOp::GatherSelect
            | SimdOp::GatherSelectProven => Some(&args[1]),
            SimdOp::StoreSelect
            | SimdOp::StoreSelectProven
            | SimdOp::ScatterSelect
            | SimdOp::ScatterSelectProven => Some(&args[2]),
            _ => None,
        };
        let mask = if let Some(arg) = mask_expr {
            Some((self.simd_buffer(arg)?, Self::simd_tail_type(&arg.ty, span)?))
        } else {
            None
        };
        let indices = if indexed {
            Some(self.simd_buffer(&args[usize::from(writing) + 1 + usize::from(mask.is_some())])?)
        } else {
            None
        };
        let buffer = if let Some(source) = source {
            source
        } else if matches!(
            op,
            SimdOp::LoadOrDefault | SimdOp::GatherOrDefault | SimdOp::GatherProven
        ) {
            let dest = self.temporary(shape);
            let zero = self.builder.ins().iconst(types::I8, 0);
            for offset in 0..shape.size {
                self.store(zero, dest, offset as i32);
            }
            dest
        } else {
            self.simd_buffer(args.last().unwrap())?
        };
        for i in 0..*n {
            let offset = (i as u32 * tail.bytes()) as i32;
            let index = if let Some(indices) = indices {
                self.load(types::I64, indices, (i * 8) as i32)
            } else {
                self.builder.ins().iconst(types::I64, i as i64)
            };
            if proven && mask.is_none() {
                let address = self.element_address(
                    data,
                    index,
                    Layout {
                        size: tail.bytes(),
                        align: 1,
                    },
                );
                if writing {
                    let lane = self.load(tail, buffer, offset);
                    self.store(lane, address, 0);
                } else {
                    let lane = self.load(tail, address, 0);
                    self.store(lane, buffer, offset);
                }
                continue;
            }
            let in_range = if proven {
                None
            } else {
                Some(self.builder.ins().icmp(IntCC::UnsignedLessThan, index, len))
            };
            let enabled = if let Some((mask, mask_ty)) = mask {
                let bit = self.load(mask_ty, mask, offset);
                let bit = self.builder.ins().icmp_imm_u(IntCC::NotEqual, bit, 0);
                if let Some(in_range) = in_range {
                    self.builder.ins().band(in_range, bit)
                } else {
                    bit
                }
            } else {
                in_range.expect("unmasked checked access")
            };
            let access = self.builder.create_block();
            let next = self.builder.create_block();
            self.builder.ins().brif(enabled, access, &[], next, &[]);
            self.builder.switch_to_block(access);
            self.builder.seal_block(access);
            let (address, access_offset) = if indexed {
                (
                    self.element_address(
                        data,
                        index,
                        Layout {
                            size: tail.bytes(),
                            align: 1,
                        },
                    ),
                    0,
                )
            } else {
                (data, offset)
            };
            if writing {
                let lane = self.load(tail, buffer, offset);
                self.store(lane, address, access_offset);
            } else {
                let lane = self.load(tail, address, access_offset);
                self.store(lane, buffer, offset);
            }
            self.builder.ins().jump(next, &[]);
            self.builder.switch_to_block(next);
            self.builder.seal_block(next);
        }
        if writing {
            Ok(NativeValue::Unit)
        } else if let Some(ty) = scalar(vector_ty) {
            Ok(NativeValue::Scalar(self.load(ty, buffer, 0)))
        } else {
            Ok(NativeValue::Aggregate(buffer))
        }
    }

    fn simd_rotate_value(
        &mut self,
        op: crate::ir::SimdOp,
        args: &[Expr],
        expr: &Expr,
    ) -> Result<NativeValue, Diagnostic> {
        use crate::ir::SimdOp;
        let span = expr.span;
        let shift = matches!(op, SimdOp::ShiftLanesLeft | SimdOp::ShiftLanesRight);
        let left = matches!(op, SimdOp::RotateLanesLeft | SimdOp::ShiftLanesLeft);
        let (n, mask) = match &expr.ty {
            Type::Simd(_, n) => (*n, false),
            Type::SimdMask(_, n) => (*n, true),
            _ => return Err(unsupported(span, "invalid SIMD rotation shape")),
        };
        let source = self.simd_buffer(&args[0])?;
        let amount = self.scalar_value(&args[1])?;
        let tail = Self::simd_tail_type(&expr.ty, span)?;
        let fill = if shift {
            let mut v = self.scalar_value(&args[2])?;
            if mask {
                if tail != types::I8 {
                    v = self.builder.ins().uextend(tail, v);
                }
                v = self.builder.ins().ineg(v);
            }
            Some(v)
        } else {
            None
        };
        let shape = layout(&expr.ty, span)?;
        let dest = self.temporary(shape);
        let modulo = self.builder.ins().iconst(types::I64, n as i64);
        let rotation = if shift {
            None
        } else {
            Some(self.builder.ins().urem(amount, modulo))
        };
        for i in 0..n {
            let offset = (i as u32 * tail.bytes()) as i32;
            let (index, next) = if let Some(fill) = fill {
                self.store(fill, dest, offset);
                // Left: amount < N-i. Right: amount <= i. Both conditions
                // establish a nonoverflowing source index before address math.
                let fits = if left {
                    self.builder
                        .ins()
                        .icmp_imm_u(IntCC::UnsignedLessThan, amount, (n - i) as i64)
                } else {
                    self.builder
                        .ins()
                        .icmp_imm_u(IntCC::UnsignedLessThanOrEqual, amount, i as i64)
                };
                let access = self.builder.create_block();
                let next = self.builder.create_block();
                self.builder.ins().brif(fits, access, &[], next, &[]);
                self.builder.switch_to_block(access);
                self.builder.seal_block(access);
                let idx = if left {
                    self.builder.ins().iadd_imm_u(amount, i as i64)
                } else {
                    let i = self.builder.ins().iconst(types::I64, i as i64);
                    self.builder.ins().isub(i, amount)
                };
                (idx, Some(next))
            } else {
                let rotation = rotation.unwrap();
                let idx = if left {
                    self.builder.ins().iadd_imm_u(rotation, i as i64)
                } else {
                    let base = self.builder.ins().iconst(types::I64, (i + n) as i64);
                    self.builder.ins().isub(base, rotation)
                };
                (self.builder.ins().urem(idx, modulo), None)
            };
            let addr = self.element_address(
                source,
                index,
                Layout {
                    size: tail.bytes(),
                    align: 1,
                },
            );
            let v = self.load(tail, addr, 0);
            self.store(v, dest, offset);
            if let Some(next) = next {
                self.builder.ins().jump(next, &[]);
                self.builder.switch_to_block(next);
                self.builder.seal_block(next);
            }
        }
        self.simd_clear_padding(dest, Self::simd_payload(&expr.ty, span)?, shape);
        if let Some(ty) = scalar(&expr.ty) {
            Ok(NativeValue::Scalar(self.load(ty, dest, 0)))
        } else {
            Ok(NativeValue::Aggregate(dest))
        }
    }

    /// Load exactly the live byte lanes, not the alignment padding.
    fn byte_chunk(&mut self,buffer:Value,offset:usize,count:usize)->Value{
        if count-offset>=16{
            return self.load(types::I8X16,buffer,offset as i32);
        }
        let zero=self.builder.ins().iconst(types::I8,0);
        let mut result=self.builder.ins().splat(types::I8X16,zero);
        for i in 0..count-offset{
            let value=self.load(types::I8,buffer,(offset+i) as i32);
            result=self.builder.ins().insertlane(result,value,i as u8);
        }
        result
    }

    fn simd_native_byte_swizzle(&mut self,source:&Expr,indices:&Expr,expr:&Expr,n:usize)->Result<NativeValue,Diagnostic>{
        if n==16 {
            let x=self.scalar_value(source)?;
            let idx=self.scalar_value(indices)?;
            return Ok(NativeValue::Scalar(self.builder.ins().swizzle(x,idx)));
        }
        // Source lane snapshots precede any effectful index evaluation.
        let data=self.simd_read_buffer(source,std::slice::from_ref(indices))?;
        let index=self.simd_read_buffer(indices,&[])?;
        let shape=layout(&expr.ty,expr.span)?;
        let dest=self.temporary(shape);
        let mut sources=Vec::with_capacity(n.div_ceil(16));
        let mut bias=Vec::with_capacity(n.div_ceil(16));
        for offset in (0..n).step_by(16){
            sources.push(self.byte_chunk(data,offset,n));
            let value=self.builder.ins().iconst(types::I8,offset as i64);
            bias.push(self.builder.ins().splat(types::I8X16,value));
        }
        for offset in (0..n).step_by(16){
            let idx=self.byte_chunk(index,offset,n);
            let mut result=self.builder.ins().swizzle(sources[0],idx);
            for i in 1..sources.len(){
                // Wrapping subtraction makes index < source chunk start
                // become >=16; CLIF swizzle guarantees zero for that lane.
                let relative=self.builder.ins().isub(idx,bias[i]);
                let part=self.builder.ins().swizzle(sources[i],relative);
                result=self.builder.ins().bor(result,part);
            }
            if n-offset>=16{self.store(result,dest,offset as i32);}
            else{
                for i in 0..n-offset{
                    let lane=self.builder.ins().extractlane(result,i as u8);
                    self.store(lane,dest,(offset+i) as i32);
                }
            }
        }
        self.simd_clear_padding(dest,n as u32,shape);
        Ok(NativeValue::Aggregate(dest))
    }

    fn simd_permute_value(
        &mut self,
        op: crate::ir::SimdOp,
        args: &[Expr],
        expr: &Expr,
    ) -> Result<NativeValue, Diagnostic> {
        use crate::ir::SimdOp;
        let span = expr.span;
        let two = matches!(op, SimdOp::Shuffle | SimdOp::ShuffleOr);
        let checked = matches!(op, SimdOp::SwizzleOr | SimdOp::ShuffleOr);
        let n = match &args[0].ty {
            Type::Simd(_, n) | Type::SimdMask(_, n) => *n,
            _ => return Err(unsupported(span, "invalid SIMD permutation shape")),
        };
        let count = match &expr.ty {
            Type::Simd(_, n) | Type::SimdMask(_, n) => *n,
            _ => return Err(unsupported(span, "invalid SIMD permutation result")),
        };
        // Rust-style byte swizzle is represented as checked permutation
        // with unsigned byte indices widened to usize and literal zero fallback.
        // Recognize that exact pure fallback before materializing wide indices.
        if self.native_ssse3 && op==SimdOp::SwizzleOr && n==count &&
           matches!(&expr.ty,Type::Simd(l,_) if matches!(l.as_ref(),Type::Int(i) if !i.signed&&i.bits==8)) &&
           let E::Simd(SimdOp::NumericCast,cast)=&args[1].kind &&
           let [indices]=cast.as_slice() &&
           indices.ty==expr.ty &&
           let E::Simd(SimdOp::Splat,zero)=&args[2].kind &&
           matches!(zero.as_slice(),[Expr{kind:E::Int(0),..}])
        {
            return self.simd_native_byte_swizzle(&args[0],indices,expr,n);
        }
        // A literal permutation of a full 128-bit register can select
        // bytes directly. Inputs and (if provided) fallback still evaluate
        // once, in order. No new instructions are assumed beyond the backend
        // target's supported shuffle legalization.
        let index_arg = &args[1 + usize::from(two)];
        if let (Some(input_ty), Some(result_ty)) = (scalar(&args[0].ty), scalar(&expr.ty))
            && input_ty.bits() == 128
            && result_ty.bits() == 128
            && let E::Simd(SimdOp::FromArray, operands) = &index_arg.kind
            && let [array] = operands.as_slice()
            && let E::Array(elements) = &array.kind
            && elements.len() == count
            && elements
                .iter()
                .all(|v| matches!(v.kind,E::Int(i) if i < (n*(1+usize::from(two))) as u128))
        {
            let a = self.scalar_value(&args[0])?;
            let b = if two { self.scalar_value(&args[1])? } else { a };
            if checked {
                self.value(args.last().unwrap())?;
            }
            // Baseline x64 does not necessarily provide SSSE3 pshufb.
            // Cranelift's generic byte-shuffle can require a runtime libcall.
            // Keep all values in registers using native extract/insert lane IR
            // instead of introducing a new runtime dependency.
            let mut value = a;
            for (out, index) in elements.iter().enumerate() {
                let E::Int(index) = index.kind else {
                    unreachable!()
                };
                let index = index as usize;
                let src = if index < n { a } else { b };
                let lane = self.builder.ins().extractlane(src, (index % n) as u8);
                value = self.builder.ins().insertlane(value, lane, out as u8);
            }
            return Ok(NativeValue::Scalar(value));
        }
        let a = self.simd_buffer(&args[0])?;
        let b = if two {
            Some(self.simd_buffer(&args[1])?)
        } else {
            None
        };
        let idx = self.simd_buffer(&args[1 + usize::from(two)])?;
        let fallback = if checked {
            Some(self.simd_buffer(args.last().unwrap())?)
        } else {
            None
        };
        let tail = Self::simd_tail_type(&expr.ty, span)?;
        let shape = layout(&expr.ty, span)?;
        let dest = self.temporary(shape);
        for i in 0..count {
            let index = self.load(types::I64, idx, (i * 8) as i32);
            let lane_offset = (i as u32 * tail.bytes()) as i32;
            let next = if let Some(f) = fallback {
                let value = self.load(tail, f, lane_offset);
                self.store(value, dest, lane_offset);
                let access = self.builder.create_block();
                let next = self.builder.create_block();
                let in_range = self.builder.ins().icmp_imm_u(
                    IntCC::UnsignedLessThan,
                    index,
                    (n * (1 + usize::from(two))) as i64,
                );
                self.builder.ins().brif(in_range, access, &[], next, &[]);
                self.builder.switch_to_block(access);
                self.builder.seal_block(access);
                Some(next)
            } else {
                None
            };
            let (base, index) = if let Some(b) = b {
                let left = self
                    .builder
                    .ins()
                    .icmp_imm_u(IntCC::UnsignedLessThan, index, n as i64);
                let idx2 = self.builder.ins().iadd_imm_s(index, -(n as i64));
                (
                    self.builder.ins().select(left, a, b),
                    self.builder.ins().select(left, index, idx2),
                )
            } else {
                (a, index)
            };
            let addr = self.element_address(
                base,
                index,
                Layout {
                    size: tail.bytes(),
                    align: 1,
                },
            );
            let v = self.load(tail, addr, 0);
            self.store(v, dest, lane_offset);
            if let Some(next) = next {
                self.builder.ins().jump(next, &[]);
                self.builder.switch_to_block(next);
                self.builder.seal_block(next);
            }
        }
        self.simd_clear_padding(dest, Self::simd_payload(&expr.ty, span)?, shape);
        if let Some(t) = scalar(&expr.ty) {
            Ok(NativeValue::Scalar(self.load(t, dest, 0)))
        } else {
            Ok(NativeValue::Aggregate(dest))
        }
    }

    fn simd_lane_value(
        &mut self,
        op: crate::ir::SimdOp,
        args: &[Expr],
        expr: &Expr,
    ) -> Result<NativeValue, Diagnostic> {
        use crate::ir::SimdOp;
        let span = expr.span;
        let writing = matches!(op, SimdOp::LaneSet | SimdOp::LaneSetChecked);
        let replacing = writing || matches!(op, SimdOp::LaneReplace | SimdOp::LaneReplaceChecked);
        let checked = matches!(
            op,
            SimdOp::LaneExtractOr | SimdOp::LaneReplaceChecked | SimdOp::LaneSetChecked
        );
        let vector_ty = if writing {
            let Type::Ptr { inner, .. } = &args[0].ty else {
                return Err(unsupported(span, "invalid SIMD lane destination"));
            };
            inner.as_ref()
        } else {
            &args[0].ty
        };
        let (n, masked) = match vector_ty {
            Type::Simd(_, n) => (*n, false),
            Type::SimdMask(_, n) => (*n, true),
            _ => return Err(unsupported(span, "invalid lane shape")),
        };
        let tail = Self::simd_tail_type(vector_ty, span)?;
        // A fixed lane of a register-sized vector needs no temporary memory.
        // The literal index itself has no evaluation effects. Other operands
        // still execute once in source order, even on a checked miss.
        if !writing
            && scalar(vector_ty).is_some()
            && let E::Int(index) = args[1].kind
        {
            let v = self.scalar_value(&args[0])?;
            let extra = if args.len() == 3 {
                Some(self.scalar_value(&args[2])?)
            } else {
                None
            };
            if index >= n as u128 {
                if checked {
                    return Ok(NativeValue::Scalar(if replacing {
                        v
                    } else {
                        extra.unwrap()
                    }));
                }
                return Err(unsupported(span, "unproved lane reached native lowering"));
            }
            let index = index as u8;
            if replacing {
                let mut value = extra.unwrap();
                if masked {
                    if tail != types::I8 {
                        value = self.builder.ins().uextend(tail, value);
                    }
                    value = self.builder.ins().ineg(value);
                }
                return Ok(NativeValue::Scalar(
                    self.builder.ins().insertlane(v, value, index),
                ));
            }
            let value = self.builder.ins().extractlane(v, index);
            return Ok(NativeValue::Scalar(if masked {
                self.builder.ins().icmp_imm_u(IntCC::NotEqual, value, 0)
            } else {
                value
            }));
        }
        let buffer = if writing {
            self.scalar_value(&args[0])?
        } else {
            self.simd_buffer(&args[0])?
        };
        let index = self.scalar_value(&args[1])?;
        let extra = if args.len() == 3 {
            Some(self.scalar_value(&args[2])?)
        } else {
            None
        };
        // The actual address is constructed only on the in-bounds path.
        let (access, done, result) = if checked {
            let access = self.builder.create_block();
            let done = self.builder.create_block();
            let ty = if masked { types::I8 } else { tail };
            let result = if replacing {
                None
            } else {
                Some(self.builder.append_block_param(done, ty))
            };
            let guard = self
                .builder
                .ins()
                .icmp_imm_u(IntCC::UnsignedLessThan, index, n as i64);
            let no = extra
                .filter(|_| !replacing)
                .map(|x| vec![x.into()])
                .unwrap_or_default();
            self.builder.ins().brif(guard, access, &[], done, &no);
            self.builder.switch_to_block(access);
            self.builder.seal_block(access);
            (Some(access), Some(done), result)
        } else {
            (None, None, None)
        };
        let address = self.element_address(
            buffer,
            index,
            Layout {
                size: tail.bytes(),
                align: 1,
            },
        );
        let returned = if replacing {
            let mut value = extra.unwrap();
            if masked {
                if tail != types::I8 {
                    value = self.builder.ins().uextend(tail, value);
                }
                value = self.builder.ins().ineg(value);
            }
            self.store(value, address, 0);
            None
        } else {
            let lane = self.load(tail, address, 0);
            Some(if masked {
                self.builder.ins().icmp_imm_u(IntCC::NotEqual, lane, 0)
            } else {
                lane
            })
        };
        if let Some(done) = done {
            let params = returned.map(|x| vec![x.into()]).unwrap_or_default();
            self.builder.ins().jump(done, &params);
            self.builder.switch_to_block(done);
            self.builder.seal_block(done);
        }
        let _ = access;
        if writing {
            Ok(NativeValue::Unit)
        } else if replacing {
            if let Some(ty) = scalar(vector_ty) {
                Ok(NativeValue::Scalar(self.load(ty, buffer, 0)))
            } else {
                Ok(NativeValue::Aggregate(buffer))
            }
        } else {
            Ok(NativeValue::Scalar(result.or(returned).unwrap()))
        }
    }

    fn simd_mask_conversion(
        &mut self,
        op: crate::ir::SimdOp,
        arg: &Expr,
        expr: &Expr,
    ) -> Result<NativeValue, Diagnostic> {
        use crate::ir::SimdOp;
        let span = expr.span;
        let mask_ty = if matches!(
            op,
            SimdOp::MaskToArray
                | SimdOp::MaskToBitmask
                | SimdOp::MaskFirstSet
                | SimdOp::MaskLastSet
        ) {
            &arg.ty
        } else {
            &expr.ty
        };
        let Type::SimdMask(_, n) = mask_ty else {
            return Err(unsupported(span, "invalid mask conversion"));
        };
        let tail = Self::simd_tail_type(mask_ty, span)?;
        let shape = layout(&expr.ty, span)?;
        if matches!(
            op,
            SimdOp::MaskToBitmask | SimdOp::MaskFirstSet | SimdOp::MaskLastSet
        ) {
            let bits = if scalar(mask_ty).is_some_and(|ty| ty.is_vector()) {
                let v = self.scalar_value(arg)?;
                let bits = self.builder.ins().vhigh_bits(types::I32, v);
                self.builder.ins().uextend(types::I64, bits)
            } else {
                let input = self.simd_buffer(arg)?;
                let mut bits = self.builder.ins().iconst(types::I64, 0);
                let lanes_per_chunk = 16 / tail.bytes() as usize;
                let full = *n / lanes_per_chunk * lanes_per_chunk;
                let packed = Self::vector_chunk_type(mask_ty, span)?;
                for i in (0..full).step_by(lanes_per_chunk) {
                    let v = self.load(packed, input, (i as u32 * tail.bytes()) as i32);
                    let v = self.builder.ins().vhigh_bits(types::I32, v);
                    let v = self.builder.ins().uextend(types::I64, v);
                    let shifted = if i == 0 {
                        v
                    } else {
                        self.builder.ins().ishl_imm_u(v, i as i64)
                    };
                    bits = self.builder.ins().bor(bits, shifted);
                }
                for i in full..*n {
                    let lane = self.load(tail, input, (i as u32 * tail.bytes()) as i32);
                    let bit = self.builder.ins().icmp_imm_u(IntCC::NotEqual, lane, 0);
                    let bit = self.builder.ins().uextend(types::I64, bit);
                    let bit = self.builder.ins().ishl_imm_u(bit, i as i64);
                    bits = self.builder.ins().bor(bits, bit);
                }
                bits
            };
            if op == SimdOp::MaskToBitmask {
                return Ok(NativeValue::Scalar(bits));
            }
            let tag = self.builder.ins().icmp_imm_u(IntCC::NotEqual, bits, 0);
            let index = if op == SimdOp::MaskFirstSet {
                self.builder.ins().ctz(bits)
            } else {
                let high = self.builder.ins().clz(bits);
                {
                    let last = self.builder.ins().iconst(types::I64, 63);
                    self.builder.ins().isub(last, high)
                }
            };
            let zero = self.builder.ins().iconst(types::I64, 0);
            let index = self.builder.ins().select(tag, index, zero);
            let result = self.temporary(shape);
            self.store(tag, result, 0);
            self.store(
                index,
                result,
                layout::payload_offset(&Type::USIZE, span)? as i32,
            );
            return Ok(NativeValue::Aggregate(result));
        }
        let input = match op {
            SimdOp::MaskFromArray => self.value(arg)?.address(span)?,
            SimdOp::MaskSplat | SimdOp::MaskFromBitmask => self.scalar_value(arg)?,
            _ => self.simd_buffer(arg)?,
        };
        let dest = self.temporary(shape);
        for i in 0..*n {
            let offset = (i as u32 * tail.bytes()) as i32;
            if op == SimdOp::MaskToArray {
                let lane = self.load(tail, input, offset);
                let bit = self.builder.ins().icmp_imm_u(IntCC::NotEqual, lane, 0);
                self.store(bit, dest, i as i32);
            } else {
                let bit = match op {
                    SimdOp::MaskFromArray => self.load(types::I8, input, i as i32),
                    SimdOp::MaskSplat => input,
                    _ => {
                        let shifted = self.builder.ins().ushr_imm_u(input, i as i64);
                        let bit = self.builder.ins().band_imm_u(shifted, 1);
                        self.builder.ins().ireduce(types::I8, bit)
                    }
                };
                let bit = if tail == types::I8 {
                    bit
                } else {
                    self.builder.ins().uextend(tail, bit)
                };
                let lane = self.builder.ins().ineg(bit);
                self.store(lane, dest, offset);
            }
        }
        if op == SimdOp::MaskToArray {
            return Ok(NativeValue::Aggregate(dest));
        }
        self.simd_clear_padding(dest, Self::simd_payload(mask_ty, span)?, shape);
        if let Some(ty) = scalar(mask_ty) {
            Ok(NativeValue::Scalar(self.load(ty, dest, 0)))
        } else {
            Ok(NativeValue::Aggregate(dest))
        }
    }

    fn simd_value(
        &mut self,
        op: crate::ir::SimdOp,
        args: &[Expr],
        expr: &Expr,
    ) -> Result<NativeValue, Diagnostic> {
        use crate::ir::SimdOp;
        if let SimdOp::ByteReshape{encode,order}=op {
            use crate::ir::SimdByteOrder;
            let arg=&args[0];let payload=if let Type::Inline(_,n)=expr.ty{n as u32}else{Self::simd_payload(&expr.ty,expr.span)?};
            let numeric=if encode{&arg.ty}else{&expr.ty};let lane=Self::simd_tail_type(numeric,expr.span)?;
            let width=lane.bytes();let reverse=order==SimdByteOrder::Big&&width>1;
            // Same register payload has a direct endian-defined representation.
            if !reverse && let (Some(a),Some(b))=(scalar(&arg.ty),scalar(&expr.ty)) && a.bytes()==payload&&b.bytes()==payload {
                let value=self.scalar_value(arg)?;let value=if a==b{value}else{self.builder.ins().bitcast(b,MemFlagsData::new().with_endianness(ir::Endianness::Little),value)};
                return Ok(NativeValue::Scalar(value));
            }
            let source=if matches!(arg.ty,Type::Inline(..)){self.value(arg)?.address(arg.span)?}else{self.simd_read_buffer(arg,&[])?};let shape=layout(&expr.ty,expr.span)?;let dest=self.temporary(shape);
            if reverse{
                let bits=ir::Type::int((width*8) as u16).ok_or_else(||unsupported(expr.span,"invalid byte lane"))?;
                for offset in (0..payload).step_by(width as usize){let value=self.load(bits,source,offset as i32);let value=self.builder.ins().bswap(value);self.store(value,dest,offset as i32);}
            }else{self.copy(dest,source,Layout{size:payload,align:1},true);}
            self.simd_clear_padding(dest,payload,shape);
            return if let Some(ty)=scalar(&expr.ty){Ok(NativeValue::Scalar(self.load(ty,dest,0)))}else{Ok(NativeValue::Aggregate(dest))};
        }
        if matches!(op, SimdOp::InterleavePair | SimdOp::DeinterleavePair) {
            let span = expr.span;
            let input_ty = &args[0].ty;
            let (Type::Simd(_, n) | Type::SimdMask(_, n)) = input_ty else {
                return Err(unsupported(span, "invalid paired permutation"));
            };
            let n = *n;
            let shape = layout(input_ty, span)?;
            let tail = Self::simd_tail_type(input_ty, span)?;
            let result = self.temporary(layout(&expr.ty, span)?);
            let payload = Self::simd_payload(input_ty, span)?;
            if scalar(input_ty).is_some_and(|ty| ty.is_vector()) {
                let a = self.scalar_value(&args[0])?;
                let b = self.scalar_value(&args[1])?;
                for half in 0..2 {
                    let mut v = a;
                    for i in 0..n {
                        let index = if op == SimdOp::InterleavePair {
                            half * n + i
                        } else {
                            i * 2 + half
                        };
                        let (which, idx) = if op == SimdOp::InterleavePair {
                            (index % 2, index / 2)
                        } else {
                            (index / n, index % n)
                        };
                        let lane = self
                            .builder
                            .ins()
                            .extractlane(if which == 0 { a } else { b }, idx as u8);
                        v = self.builder.ins().insertlane(v, lane, i as u8);
                    }
                    self.store(v, result, (half as u32 * shape.size) as i32);
                }
            } else {
                let a = self.simd_buffer(&args[0])?;
                let b = self.simd_buffer(&args[1])?;
                for half in 0..2 {
                    let dest = self.offset(result, half as u32 * shape.size);
                    for i in 0..n {
                        let index = if op == SimdOp::InterleavePair {
                            half * n + i
                        } else {
                            i * 2 + half
                        };
                        let (which, idx) = if op == SimdOp::InterleavePair {
                            (index % 2, index / 2)
                        } else {
                            (index / n, index % n)
                        };
                        let lane = self.load(
                            tail,
                            if which == 0 { a } else { b },
                            (idx as u32 * tail.bytes()) as i32,
                        );
                        self.store(lane, dest, (i as u32 * tail.bytes()) as i32);
                    }
                    self.simd_clear_padding(dest, payload, shape);
                }
            }
            return Ok(NativeValue::Aggregate(result));
        }
        if op == SimdOp::ExtractRange {
            let span = expr.span;
            let source = self.simd_buffer(&args[0])?;
            let start = self.scalar_value(&args[1])?;
            let tail = Self::simd_tail_type(&expr.ty, span)?;
            let address = self.element_address(
                source,
                start,
                Layout {
                    size: tail.bytes(),
                    align: 1,
                },
            );
            let payload = Self::simd_payload(&expr.ty, span)?;
            let shape = layout(&expr.ty, span)?;
            let result = self.temporary(shape);
            self.copy(
                result,
                address,
                Layout {
                    size: payload as u32,
                    align: 1,
                },
                true,
            );
            self.simd_clear_padding(result, payload, shape);
            return if let Some(ty) = scalar(&expr.ty) {
                Ok(NativeValue::Scalar(self.load(ty, result, 0)))
            } else {
                Ok(NativeValue::Aggregate(result))
            };
        }
        if op == SimdOp::LaneCount {
            self.value(&args[0])?;
            let (Type::Simd(_, n) | Type::SimdMask(_, n)) = args[0].ty else {
                return Err(unsupported(expr.span, "invalid SIMD lane count"));
            };
            return Ok(NativeValue::Scalar(
                self.builder.ins().iconst(types::I64, n as i64),
            ));
        }
        if op == SimdOp::BorrowArray {
            return self.value(&args[0]);
        }

        let span = expr.span;
        let wide = Self::wide_vector(&expr.ty) || args.iter().any(|arg| Self::wide_vector(&arg.ty));
        match (op, args) {
            (op, _)
                if op.is_float_op()
                    && !matches!(
                        op,
                        SimdOp::FloatAbs
                            | SimdOp::FloatNeg
                            | SimdOp::FloatRecip
                            | SimdOp::FloatSqrt
                            | SimdOp::FloatToDegrees
                            | SimdOp::FloatToRadians
                            | SimdOp::FloatCopySign
                    ) =>
            {
                self.simd_float_value(op, args, expr)
            }
            (
                SimdOp::NumericCast
                | SimdOp::ProvenCast
                | SimdOp::FloatToIntProven
                | SimdOp::ToBits
                | SimdOp::FromBits
                | SimdOp::MaskCast
                | SimdOp::MaskToSimd
                | SimdOp::MaskFromSimd
                | SimdOp::MaskFromNonzero,
                [arg],
            ) => self.simd_cast_value(op, arg, expr),
            (
                SimdOp::ProvenDiv
                | SimdOp::ProvenRem
                | SimdOp::DivOr
                | SimdOp::RemOr
                | SimdOp::IntClamp
                | SimdOp::AddOr
                | SimdOp::SubOr
                | SimdOp::MulOr
                | SimdOp::ClampOr,
                _,
            ) => self.simd_div_clamp_value(op, args, expr),
            (op, [arg]) if op.is_bit_transform() || op.is_reduce_integer() => {
                self.simd_bit_reduce_value(op, arg, expr)
            }
            (
                SimdOp::RotateLanesLeft
                | SimdOp::RotateLanesRight
                | SimdOp::ShiftLanesLeft
                | SimdOp::ShiftLanesRight,
                _,
            ) => self.simd_rotate_value(op, args, expr),
            (SimdOp::Swizzle | SimdOp::SwizzleOr | SimdOp::Shuffle | SimdOp::ShuffleOr, _) => {
                self.simd_permute_value(op, args, expr)
            }
            (
                SimdOp::LaneExtract
                | SimdOp::LaneExtractOr
                | SimdOp::LaneReplace
                | SimdOp::LaneReplaceChecked
                | SimdOp::LaneSet
                | SimdOp::LaneSetChecked,
                _,
            ) => self.simd_lane_value(op, args, expr),
            (
                SimdOp::MaskFromArray
                | SimdOp::MaskToArray
                | SimdOp::MaskSplat
                | SimdOp::MaskFromBitmask
                | SimdOp::MaskToBitmask
                | SimdOp::MaskFirstSet
                | SimdOp::MaskLastSet,
                [arg],
            ) => self.simd_mask_conversion(op, arg, expr),
            (
                SimdOp::LoadOr
                | SimdOp::LoadOrDefault
                | SimdOp::LoadSelect
                | SimdOp::StoreSelect
                | SimdOp::LoadSelectProven
                | SimdOp::StoreSelectProven
                | SimdOp::GatherOr
                | SimdOp::GatherOrDefault
                | SimdOp::GatherSelect
                | SimdOp::GatherSelectProven
                | SimdOp::GatherProven
                | SimdOp::Scatter
                | SimdOp::ScatterSelect
                | SimdOp::ScatterProven
                | SimdOp::ScatterSelectProven,
                _,
            ) => self.simd_guarded_memory(op, args, expr),
            (SimdOp::PtrCast | SimdOp::PtrWithAddrUnproven | SimdOp::PtrWrappingOffset{..},_)=>{
                let Type::Simd(lane,n)=&expr.ty else{return Err(unsupported(span,"invalid pointer vector operation"));};
                let Type::RawPtr{inner,..}=lane.as_ref() else{return Err(unsupported(span,"invalid pointer lane"));};
                let shape=layout(&expr.ty,span)?;
                let base=self.simd_buffer(&args[0])?;
                let other=if args.len()>1{Some(self.simd_buffer(&args[1])?)}else{None};
                let result=self.temporary(shape);
                for i in 0..*n{
                    let offset=(i*8) as i32;
                    let address=self.load(types::I64,base,offset);
                    let value=match op{
                        SimdOp::PtrCast=>address,
                        SimdOp::PtrWithAddrUnproven=>self.load(types::I64,other.unwrap(),offset),
                        SimdOp::PtrWrappingOffset{bytes,subtract}=>{
                            let stride=if bytes{1}else{layout(inner,span)?.size};
                            let delta=self.load(types::I64,other.unwrap(),offset);
                            let delta=self.builder.ins().imul_imm_u(delta,i64::from(stride));
                            if subtract{self.builder.ins().isub(address,delta)}else{self.builder.ins().iadd(address,delta)}
                        }
                        _=>unreachable!(),
                    };
                    self.store(value,result,offset);
                }
                if let Some(ty)=scalar(&expr.ty){Ok(NativeValue::Scalar(self.load(ty,result,0)))}else{
                    self.simd_clear_padding(result,Self::simd_payload(&expr.ty,span)?,shape);Ok(NativeValue::Aggregate(result))
                }
            }
            (SimdOp::PtrsFromSlice | SimdOp::PtrsFromSliceSelect,_)=>{
                let selected=op==SimdOp::PtrsFromSliceSelect;
                let Type::Simd(lane,n)=&expr.ty else{return Err(unsupported(span,"invalid indexed pointer result"));};
                let Type::RawPtr{inner,..}=lane.as_ref() else{return Err(unsupported(span,"expected raw pointer lanes"));};
                let item=layout(inner,span)?;
                let NativeValue::Pair(data,_)=self.value(&args[0])? else{return Err(unsupported(span,"pointer construction expects slice"));};
                let indices=self.simd_buffer(&args[1])?;
                let mask=if selected{Some(self.simd_buffer(&args[2])?)}else{None};
                let shape=layout(&expr.ty,span)?;
                let result=if selected{self.simd_buffer(&args[3])?}else{self.temporary(shape)};
                for i in 0..*n{
                    let offset=(i*8) as i32;
                    let next=if let Some(mask)=mask{
                        let bit=self.load(types::I64,mask,offset);let enabled=self.builder.ins().icmp_imm_u(IntCC::NotEqual,bit,0);
                        let access=self.builder.create_block();let next=self.builder.create_block();
                        self.builder.ins().brif(enabled,access,&[],next,&[]);self.builder.switch_to_block(access);self.builder.seal_block(access);Some(next)
                    }else{None};
                    let idx=self.load(types::I64,indices,offset);
                    let address=self.element_address(data,idx,item);
                    self.store(address,result,offset);
                    if let Some(next)=next{self.builder.ins().jump(next,&[]);self.builder.switch_to_block(next);self.builder.seal_block(next);}
                }
                if let Some(ty)=scalar(&expr.ty){Ok(NativeValue::Scalar(self.load(ty,result,0)))}else{
                    self.simd_clear_padding(result,Self::simd_payload(&expr.ty,span)?,shape);Ok(NativeValue::Aggregate(result))
                }
            }
            (SimdOp::GatherPointers | SimdOp::GatherPointersSelect | SimdOp::ScatterPointers | SimdOp::ScatterPointersSelect, _) => {
                let writing=matches!(op,SimdOp::ScatterPointers|SimdOp::ScatterPointersSelect);
                let selected=matches!(op,SimdOp::GatherPointersSelect|SimdOp::ScatterPointersSelect);
                let vector_ty=if writing{&args[0].ty}else{&expr.ty};
                let Type::Simd(_,n)=vector_ty else{return Err(unsupported(span,"invalid SIMD pointer shape"));};
                let shape=layout(vector_ty,span)?;
                let tail=Self::simd_tail_type(vector_ty,span)?;
                let source=if writing{Some(self.simd_buffer(&args[0])?)}else{None};
                let base=&args[usize::from(writing)];
                let contiguous=matches!(base.ty,Type::RawPtr{..});
                let pointers=if contiguous{self.scalar_value(base)?}else if matches!(base.ty,Type::Simd(..)){self.simd_buffer(base)?}else{
                    let address=self.value(base)?.address(span)?;
                    let pointers=self.temporary(layout(&base.ty,span)?);
                    self.copy(pointers,address,layout(&base.ty,span)?,true);
                    pointers
                };
                let mask=if selected{
                    let arg=&args[usize::from(writing)+1];
                    Some((self.simd_buffer(arg)?,Self::simd_tail_type(&arg.ty,span)?))
                }else{None};
                let buffer=if let Some(source)=source{source}else if selected{self.simd_buffer(&args[2])?}else{
                    self.temporary(shape)
                };
                if contiguous && !selected {
                    if writing {
                        self.simd_copy_payload(pointers,buffer,vector_ty,span)?;
                        return Ok(NativeValue::Unit);
                    }
                    if let Some(ty)=scalar(vector_ty){return Ok(NativeValue::Scalar(self.load(ty,pointers,0)));}
                    self.simd_copy_payload(buffer,pointers,vector_ty,span)?;
                    self.simd_clear_padding(buffer,Self::simd_payload(vector_ty,span)?,shape);
                    return Ok(NativeValue::Aggregate(buffer));
                }
                for i in 0..*n {
                    let offset=(i as u32*tail.bytes()) as i32;
                    let next=if let Some((mask,mask_ty))=mask {
                        let bit=self.load(mask_ty,mask,offset);
                        let enabled=self.builder.ins().icmp_imm_u(IntCC::NotEqual,bit,0);
                        let access=self.builder.create_block();let next=self.builder.create_block();
                        self.builder.ins().brif(enabled,access,&[],next,&[]);
                        self.builder.switch_to_block(access);self.builder.seal_block(access);
                        Some(next)
                    }else{None};
                    let (pointer,at)=if contiguous{(pointers,offset)}else{(self.load(types::I64,pointers,(i*8) as i32),0)};
                    if writing{let v=self.load(tail,buffer,offset);self.store(v,pointer,at);}
                    else{let v=self.load(tail,pointer,at);self.store(v,buffer,offset);}
                    if let Some(next)=next{self.builder.ins().jump(next,&[]);self.builder.switch_to_block(next);self.builder.seal_block(next);}
                }
                if writing{Ok(NativeValue::Unit)}else if let Some(ty)=scalar(vector_ty){Ok(NativeValue::Scalar(self.load(ty,buffer,0)))}else{
                    self.simd_clear_padding(buffer,Self::simd_payload(vector_ty,span)?,shape);
                    Ok(NativeValue::Aggregate(buffer))
                }
            }
            (SimdOp::LoadChunkOr | SimdOp::StoreChunkIfPresent, _) => {
                let writing = op == SimdOp::StoreChunkIfPresent;
                let vector_ty = if writing { &args[0].ty } else { &expr.ty };
                let Type::Simd(_, n) = vector_ty else { return Err(unsupported(span, "invalid SIMD chunk")); };
                let source = if writing { Some(self.simd_buffer(&args[0])?) } else { None };
                let NativeValue::Pair(data, len) = self.value(&args[usize::from(writing)])? else {
                    return Err(unsupported(span, "SIMD chunk requires slice"));
                };
                let index = self.scalar_value(&args[usize::from(writing)+1])?;
                // Capture fallback before the guard, including any operand effects.
                let dest = if writing { None } else { Some(self.simd_buffer(&args[2])?) };
                let payload = Self::simd_payload(vector_ty, span)?;
                let divisor = self.builder.ins().iconst(types::I64, *n as i64);
                let chunks = self.builder.ins().udiv(len, divisor);
                let valid = self.builder.ins().icmp(IntCC::UnsignedLessThan, index, chunks);
                let access = self.builder.create_block();
                let done = self.builder.create_block();
                self.builder.ins().brif(valid, access, &[], done, &[]);
                self.builder.switch_to_block(access);
                self.builder.seal_block(access);
                // Only a valid chunk ever forms a byte-scaled address.
                let offset = self.builder.ins().imul_imm_u(index, i64::from(payload));
                let address = self.builder.ins().iadd(data, offset);
                if let Some(source) = source {
                    self.simd_copy_payload(address, source, vector_ty, span)?;
                } else {
                    self.simd_copy_payload(dest.unwrap(), address, vector_ty, span)?;
                }
                self.builder.ins().jump(done, &[]);
                self.builder.switch_to_block(done);
                self.builder.seal_block(done);
                if let Some(dest) = dest {
                    if let Some(ty) = scalar(vector_ty) { Ok(NativeValue::Scalar(self.load(ty, dest, 0))) }
                    else { Ok(NativeValue::Aggregate(dest)) }
                } else { Ok(NativeValue::Unit) }
            }
            (SimdOp::LoadChunkProven | SimdOp::StoreChunkProven, _) => {
                let writing = op == SimdOp::StoreChunkProven;
                let vector_ty = if writing { &args[0].ty } else { &expr.ty };
                let Type::Simd(_, _) = vector_ty else { return Err(unsupported(span, "invalid SIMD chunk")); };
                let value = if writing {
                    Some(if Self::wide_vector(vector_ty) { NativeValue::Aggregate(self.simd_snapshot(&args[0])?) } else { self.value(&args[0])? })
                } else { None };
                let NativeValue::Pair(data, _) = self.value(&args[usize::from(writing)])? else {
                    return Err(unsupported(span, "SIMD chunk requires slice"));
                };
                let index = self.scalar_value(args.last().unwrap())?;
                let payload = Self::simd_payload(vector_ty, span)?;
                let offset = self.builder.ins().imul_imm_u(index, i64::from(payload));
                let address = self.builder.ins().iadd(data, offset);
                if let Some(value) = value {
                    match value {
                        NativeValue::Scalar(v) => self.store(v, address, 0),
                        NativeValue::Aggregate(v) => self.simd_copy_payload(address, v, vector_ty, span)?,
                        _ => return Err(unsupported(span, "invalid SIMD chunk store")),
                    }
                    return Ok(NativeValue::Unit);
                }
                if let Some(ty) = scalar(vector_ty) { return Ok(NativeValue::Scalar(self.load(ty, address, 0))); }
                let shape = layout(vector_ty, span)?;
                let dest = self.temporary(shape);
                self.simd_copy_payload(dest, address, vector_ty, span)?;
                self.simd_clear_padding(dest, payload, shape);
                Ok(NativeValue::Aggregate(dest))
            }
            (SimdOp::FromSlice, [arg]) => {
                let NativeValue::Pair(source, _) = self.value(arg)? else {
                    return Err(unsupported(span, "SIMD load requires a slice"));
                };
                if let Some(ty) = scalar(&expr.ty) {
                    return Ok(NativeValue::Scalar(self.load(ty, source, 0)));
                }
                let shape = layout(&expr.ty, span)?;
                let payload = Self::simd_payload(&expr.ty, span)?;
                let dest = self.temporary(shape);
                self.simd_copy_payload(dest, source, &expr.ty, span)?;
                self.simd_clear_padding(dest, payload, shape);
                Ok(NativeValue::Aggregate(dest))
            }
            (SimdOp::CopyToSlice, [vector, arg]) => {
                if Self::wide_vector(&vector.ty) && !super::has_effect(arg) {
                    // A pure destination cannot invalidate the already-evaluated
                    // source. Memmove preserves by-value overlap semantics without
                    // a second payload snapshot, including shifted destinations.
                    let source=self.value(vector)?.address(span)?;
                    let NativeValue::Pair(dest,_)=self.value(arg)? else{return Err(unsupported(span,"SIMD store requires a mutable slice"));};
                    let payload=Self::simd_payload(&vector.ty,span)?;
                    if payload<=64 {
                        // For small payloads capture every register/scalar
                        // before any store, including odd tails. This gives
                        // overlap-safe semantics without a memmove libcall.
                        let chunk=Self::vector_chunk_type(&vector.ty,span)?;
                        let tail=Self::simd_tail_type(&vector.ty,span)?;
                        let full=payload/16*16;
                        let mut loaded=Vec::new();
                        for offset in (0..full).step_by(16){
                            loaded.push((self.load(chunk,source,offset as i32),offset as i32));
                        }
                        for offset in (full..payload).step_by(tail.bytes() as usize){
                            loaded.push((self.load(tail,source,offset as i32),offset as i32));
                        }
                        for (value,offset) in loaded{self.store(value,dest,offset);}
                    }else{
                        self.copy(dest,source,Layout{size:payload,align:1},false);
                    }
                    return Ok(NativeValue::Unit);
                }
                let value = if Self::wide_vector(&vector.ty) {
                    NativeValue::Aggregate(self.simd_snapshot(vector)?)
                } else {
                    self.value(vector)?
                };
                let NativeValue::Pair(dest, _) = self.value(arg)? else {
                    return Err(unsupported(span, "SIMD store requires a mutable slice"));
                };
                match value {
                    NativeValue::Scalar(value) => self.store(value, dest, 0),
                    NativeValue::Aggregate(source) => {
                        self.simd_copy_payload(dest, source, &vector.ty, span)?
                    }
                    _ => return Err(unsupported(span, "invalid SIMD store value")),
                }
                Ok(NativeValue::Unit)
            }
            (SimdOp::FromArray | SimdOp::ToArray, [arg]) if wide => {
                let source = self.value(arg)?.address(arg.span)?;
                // An array has precisely N lane bytes; its source has no vector padding.
                let payload = Self::simd_payload(
                    if op == SimdOp::FromArray {
                        &expr.ty
                    } else {
                        &arg.ty
                    },
                    span,
                )?;
                let shape = layout(&expr.ty, span)?;
                let dest = self.temporary(shape);
                self.copy(
                    dest,
                    source,
                    Layout {
                        size: payload,
                        align: 1,
                    },
                    true,
                );
                self.simd_clear_padding(dest, payload, shape);
                Ok(NativeValue::Aggregate(dest))
            }
            (SimdOp::FromArray, [arg]) => {
                let address = self.value(arg)?.address(arg.span)?;
                let ty = scalar(&expr.ty).ok_or_else(|| unsupported(span, "invalid SIMD shape"))?;
                Ok(NativeValue::Scalar(self.load(ty, address, 0)))
            }
            (SimdOp::ToArray, [arg]) => {
                let vector = self.scalar_value(arg)?;
                let dest = self.temporary(layout(&expr.ty, span)?);
                self.store(vector, dest, 0);
                Ok(NativeValue::Aggregate(dest))
            }
            (SimdOp::Splat, [arg]) => {
                let lane = self.scalar_value(arg)?;
                let ty = Self::vector_chunk_type(&expr.ty, span)?;
                let vector = self.builder.ins().splat(ty, lane);
                if !wide {
                    return Ok(NativeValue::Scalar(vector));
                }
                let shape = layout(&expr.ty, span)?;
                let payload = Self::simd_payload(&expr.ty, span)?;
                let full = payload / 16 * 16;
                let dest = self.temporary(shape);
                for offset in (0..full).step_by(16) {
                    self.store(vector, dest, offset as i32);
                }
                let bytes = self.builder.func.dfg.value_type(lane).bytes();
                for offset in (full..payload).step_by(bytes as usize) {
                    self.store(lane, dest, offset as i32);
                }
                self.simd_clear_padding(dest, payload, shape);
                Ok(NativeValue::Aggregate(dest))
            }
            _ => {
                let first = args
                    .first()
                    .ok_or_else(|| unsupported(span, "invalid SIMD operation arity"))?;
                let lane = match &first.ty {
                    Type::Simd(lane, _) | Type::SimdMask(lane, _) => lane,
                    _ => return Err(unsupported(span, "expected SIMD input")),
                };
                if !wide {
                    let mut values = Vec::with_capacity(args.len());
                    for arg in args {
                        values.push(self.scalar_value(arg)?);
                    }
                    return Ok(NativeValue::Scalar(
                        self.simd_chunk(op, lane, &values, span)?,
                    ));
                }
                let payload = Self::simd_payload(&first.ty, span)?;
                let full = payload / 16 * 16;
                let lane_bytes = layout(lane, span)?.size;
                let result_is_bool = matches!(op, SimdOp::MaskAny | SimdOp::MaskAll);
                let mut inputs = Vec::with_capacity(args.len());
                // Preserve by-value semantics: later operands may mutate earlier lvalues.
                for arg in args {
                    let address = self.simd_snapshot(arg)?;
                    inputs.push((
                        address,
                        Self::vector_chunk_type(&arg.ty, span)?,
                        Self::simd_tail_type(&arg.ty, span)?,
                    ));
                }
                let dest = if result_is_bool {
                    None
                } else {
                    Some(self.temporary(layout(&expr.ty, span)?))
                };
                let mut reduced = if result_is_bool {
                    Some(
                        self.builder
                            .ins()
                            .iconst(types::I8, i64::from(op == SimdOp::MaskAll)),
                    )
                } else {
                    None
                };
                for offset in (0..full)
                    .step_by(16)
                    .chain((full..payload).step_by(lane_bytes as usize))
                {
                    let values: Vec<_> = inputs
                        .iter()
                        .map(|&(address, packed, tail)| {
                            self.load(
                                if offset < full { packed } else { tail },
                                address,
                                offset as i32,
                            )
                        })
                        .collect();
                    let chunk = self.simd_chunk(op, lane, &values, span)?;
                    if let Some(address) = dest {
                        self.store(chunk, address, offset as i32);
                    } else if let Some(previous) = reduced {
                        reduced = Some(if op == SimdOp::MaskAll {
                            self.builder.ins().band(previous, chunk)
                        } else {
                            self.builder.ins().bor(previous, chunk)
                        });
                    }
                }
                if let Some(address) = dest {
                    self.simd_clear_padding(address, payload, layout(&expr.ty, span)?);
                    Ok(NativeValue::Aggregate(address))
                } else {
                    Ok(NativeValue::Scalar(reduced.expect("mask reduction")))
                }
            }
        }
    }

    fn simd_float_value(
        &mut self,
        op: crate::ir::SimdOp,
        args: &[Expr],
        expr: &Expr,
    ) -> Result<NativeValue, Diagnostic> {
        use crate::ir::SimdOp;
        let span = expr.span;
        let Type::Simd(l, n) = &args[0].ty else {
            return Err(unsupported(span, "invalid float SIMD input"));
        };
        let Type::CFloat(w) = l.as_ref() else {
            return Err(unsupported(span, "expected float lane"));
        };
        let lane = Self::simd_tail_type(&args[0].ty, span)?;
        let bits = ir::Type::int(*w as u16).unwrap();
        let sign = 1u64 << (*w - 1);
        let exponent = if *w == 32 {
            0x7f800000
        } else {
            0x7ff0000000000000u64
        };
        let fraction = if *w == 32 {
            0x007fffff
        } else {
            0x000fffffffffffffu64
        };
        // Fused rounding is part of mul_add's semantics. The baseline uses
        // the hosted libm call per lane; FMA-capable CPUs can do the exact
        // same fused operation directly on full packed chunks and scalar tails.
        if op == SimdOp::FloatMulAdd && self.has_native_fma() {
            if scalar(&expr.ty).is_some_and(|ty|ty.is_vector()) {
                let a=self.scalar_value(&args[0])?;
                let b=self.scalar_value(&args[1])?;
                let c=self.scalar_value(&args[2])?;
                return Ok(NativeValue::Scalar(self.builder.ins().fma(a,b,c)));
            }
            let dest=self.temporary(layout(&expr.ty,span)?);
            self.simd_fma_into(args,expr,dest)?;
            return Ok(NativeValue::Aggregate(dest));
        }
        let mut v = Vec::new();
        for arg in args {
            v.push(self.simd_buffer(arg)?);
        }
        let reduce = op.is_float_reduce();
        let shape = layout(&expr.ty, span)?;
        let dest = if reduce {
            None
        } else {
            Some(self.temporary(shape))
        };
        let mut acc = if reduce {
            Some(self.load(lane, v[0], 0))
        } else {
            None
        };
        for i in if reduce { 1 } else { 0 }..*n {
            let offset = (i as u32 * lane.bytes()) as i32;
            let a = if let Some(a) = acc {
                a
            } else {
                self.load(lane, v[0], offset)
            };
            let b = if reduce {
                Some(self.load(lane, v[0], offset))
            } else {
                v.get(1).map(|b| self.load(lane, *b, offset))
            };
            let result = match op {
                SimdOp::FloatAbs => self.builder.ins().fabs(a),
                SimdOp::FloatNeg => self.builder.ins().fneg(a),
                SimdOp::FloatSignum => {
                    let raw = self.builder.ins().bitcast(bits, MemFlagsData::new(), a);
                    let s = self.builder.ins().band_imm_u(raw, sign as i64);
                    let one = if *w == 32 {
                        0x3f800000
                    } else {
                        0x3ff0000000000000
                    };
                    let signed = self.builder.ins().bor_imm_u(s, one);
                    let signed = self
                        .builder
                        .ins()
                        .bitcast(lane, MemFlagsData::new(), signed);
                    let nan = self.builder.ins().fcmp(FloatCC::Unordered, a, a);
                    self.builder.ins().select(nan, a, signed)
                }
                SimdOp::FloatCopySign => self.builder.ins().fcopysign(a, b.unwrap()),
                SimdOp::FloatRecip => {
                    let one = if *w == 32 {
                        self.builder
                            .ins()
                            .f32const(Ieee32::with_bits(1f32.to_bits()))
                    } else {
                        self.builder
                            .ins()
                            .f64const(Ieee64::with_bits(1f64.to_bits()))
                    };
                    self.builder.ins().fdiv(one, a)
                }
                SimdOp::FloatTrunc | SimdOp::FloatFloor | SimdOp::FloatCeil
                | SimdOp::FloatRound | SimdOp::FloatRoundTiesEven | SimdOp::FloatFract =>
                    self.scalar_float_round(op,a,*w),
                SimdOp::FloatClamp | SimdOp::FloatClampOr => {
                    let lo = b.unwrap();
                    let hi = self.load(lane, v[2], offset);
                    let below = self.builder.ins().fcmp(FloatCC::LessThan, a, lo);
                    let above = self.builder.ins().fcmp(FloatCC::GreaterThan, a, hi);
                    let clamped = self.builder.ins().select(above, hi, a);
                    let clamped = self.builder.ins().select(below, lo, clamped);
                    if op == SimdOp::FloatClampOr {
                        let fallback = self.load(lane, v[3], offset);
                        let ordered = self.builder.ins().fcmp(FloatCC::LessThanOrEqual, lo, hi);
                        self.builder.ins().select(ordered, clamped, fallback)
                    } else {
                        clamped
                    }
                }
                op if op.hosted_math() => {
                    let symbol = op.math_symbol(*w as u8).expect("validated math lane");
                    let mut signature = self.module.make_signature();
                    let arity = if op == SimdOp::FloatMulAdd { 3 } else { 1 };
                    signature
                        .params
                        .extend((0..arity).map(|_| AbiParam::new(lane)));
                    signature.returns.push(AbiParam::new(lane));
                    let id = self
                        .module
                        .declare_function(symbol, Linkage::Import, &signature)
                        .map_err(|e| backend_error(span, e))?;
                    let callee = self.module.declare_func_in_func(id, self.builder.func);
                    if op == SimdOp::FloatMulAdd {
                        let c = self.load(lane, v[2], offset);
                        let inst = self.builder.ins().call(callee, &[a, b.unwrap(), c]);
                        self.builder.inst_results(inst)[0]
                    } else {
                        let inst = self.builder.ins().call(callee, &[a]);
                        let first = self.builder.inst_results(inst)[0];
                        if op == SimdOp::FloatLog {
                            let inst = self.builder.ins().call(callee, &[b.unwrap()]);
                            let second = self.builder.inst_results(inst)[0];
                            self.builder.ins().fdiv(first, second)
                        } else {
                            first
                        }
                    }
                }
                SimdOp::FloatReduceSum => self.builder.ins().fadd(a, b.unwrap()),
                SimdOp::FloatReduceProduct => self.builder.ins().fmul(a, b.unwrap()),
                SimdOp::FloatMin
                | SimdOp::FloatMax
                | SimdOp::FloatReduceMin
                | SimdOp::FloatReduceMax => {
                    let b = b.unwrap();
                    let min = matches!(op, SimdOp::FloatMin | SimdOp::FloatReduceMin);
                    let ab = self.builder.ins().bitcast(bits, MemFlagsData::new(), a);
                    let bb = self.builder.ins().bitcast(bits, MemFlagsData::new(), b);
                    let tie = if min {
                        self.builder.ins().bor(ab, bb)
                    } else {
                        self.builder.ins().band(ab, bb)
                    };
                    let tie = self.builder.ins().bitcast(lane, MemFlagsData::new(), tie);
                    let eq = self.builder.ins().fcmp(FloatCC::Equal, a, b);
                    let cmp = self.builder.ins().fcmp(
                        if min {
                            FloatCC::LessThan
                        } else {
                            FloatCC::GreaterThan
                        },
                        a,
                        b,
                    );
                    let normal = self.builder.ins().select(cmp, a, b);
                    let normal = self.builder.ins().select(eq, tie, normal);
                    let an = self.builder.ins().fcmp(FloatCC::Unordered, a, a);
                    let bn = self.builder.ins().fcmp(FloatCC::Unordered, b, b);
                    let result = self.builder.ins().select(bn, a, normal);
                    self.builder.ins().select(an, b, result)
                }
                _ => {
                    let b = self.builder.ins().bitcast(bits, MemFlagsData::new(), a);
                    let mag = self.builder.ins().band_imm_u(b, (!sign) as i64);
                    let exp = self.builder.ins().band_imm_u(b, exponent as i64);
                    let frac = self.builder.ins().band_imm_u(b, fraction as i64);
                    let bit = match op {
                        SimdOp::FloatIsNan => self.builder.ins().icmp_imm_u(
                            IntCC::UnsignedGreaterThan,
                            mag,
                            exponent as i64,
                        ),
                        SimdOp::FloatIsFinite => {
                            self.builder
                                .ins()
                                .icmp_imm_u(IntCC::NotEqual, exp, exponent as i64)
                        }
                        SimdOp::FloatIsInfinite => {
                            self.builder
                                .ins()
                                .icmp_imm_u(IntCC::Equal, mag, exponent as i64)
                        }
                        SimdOp::FloatIsSignPositive | SimdOp::FloatIsSignNegative => {
                            let signbit = self.builder.ins().band_imm_u(b, sign as i64);
                            self.builder.ins().icmp_imm_u(
                                if op == SimdOp::FloatIsSignPositive {
                                    IntCC::Equal
                                } else {
                                    IntCC::NotEqual
                                },
                                signbit,
                                0,
                            )
                        }
                        SimdOp::FloatIsNormal => {
                            let nonzero = self.builder.ins().icmp_imm_u(IntCC::NotEqual, exp, 0);
                            let finite = self.builder.ins().icmp_imm_u(
                                IntCC::NotEqual,
                                exp,
                                exponent as i64,
                            );
                            self.builder.ins().band(nonzero, finite)
                        }
                        SimdOp::FloatIsSubnormal => {
                            let zero = self.builder.ins().icmp_imm_u(IntCC::Equal, exp, 0);
                            let nonzero = self.builder.ins().icmp_imm_u(IntCC::NotEqual, frac, 0);
                            self.builder.ins().band(zero, nonzero)
                        }
                        _ => self.builder.ins().icmp_imm_u(IntCC::Equal, mag, 0),
                    };
                    let bit = self.builder.ins().uextend(bits, bit);
                    self.builder.ins().ineg(bit)
                }
            };
            if let Some(dest) = dest {
                self.store(result, dest, offset);
            } else {
                acc = Some(result);
            }
        }
        if let Some(dest) = dest {
            self.simd_clear_padding(dest, Self::simd_payload(&expr.ty, span)?, shape);
            if let Some(t) = scalar(&expr.ty) {
                Ok(NativeValue::Scalar(self.load(t, dest, 0)))
            } else {
                Ok(NativeValue::Aggregate(dest))
            }
        } else {
            Ok(NativeValue::Scalar(acc.unwrap()))
        }
    }

    fn simd_cast_value(
        &mut self,
        op: crate::ir::SimdOp,
        arg: &Expr,
        expr: &Expr,
    ) -> Result<NativeValue, Diagnostic> {
        use crate::ir::SimdOp;
        let span = expr.span;
        let (source, n) = match &arg.ty {
            Type::Simd(l, n) | Type::SimdMask(l, n) => (l, *n),
            _ => return Err(unsupported(span, "invalid cast input")),
        };
        let target = match &expr.ty {
            Type::Simd(l, _) | Type::SimdMask(l, _) => l,
            _ => return Err(unsupported(span, "invalid cast result")),
        };
        let src_tail = Self::simd_tail_type(&arg.ty, span)?;
        let dst_tail = Self::simd_tail_type(&expr.ty, span)?;
        let vector = if scalar(&arg.ty).is_some() {
            Some(self.scalar_value(arg)?)
        } else {
            None
        };
        let buffer = if vector.is_none() {
            Some(self.simd_buffer(arg)?)
        } else {
            None
        };
        let shape = layout(&expr.ty, span)?;
        let dest = self.temporary(shape);
        for i in 0..n {
            let v = if let Some(vector) = vector {
                self.builder.ins().extractlane(vector, i as u8)
            } else {
                self.load(
                    src_tail,
                    buffer.unwrap(),
                    (i as u32 * src_tail.bytes()) as i32,
                )
            };
            let v = match op {
                SimdOp::ToBits | SimdOp::FromBits | SimdOp::MaskToSimd | SimdOp::MaskFromSimd => {
                    self.builder.ins().bitcast(dst_tail, MemFlagsData::new(), v)
                }
                SimdOp::MaskFromNonzero => {
                    let bit = self.builder.ins().icmp_imm_u(IntCC::NotEqual, v, 0);
                    let bit = if dst_tail == types::I8 {
                        bit
                    } else {
                        self.builder.ins().uextend(dst_tail, bit)
                    };
                    self.builder.ins().ineg(bit)
                }
                SimdOp::MaskCast => {
                    if src_tail == dst_tail {
                        v
                    } else if src_tail.bits() > dst_tail.bits() {
                        self.builder.ins().ireduce(dst_tail, v)
                    } else {
                        self.builder.ins().sextend(dst_tail, v)
                    }
                }
                _ => match (source.as_ref(), target.as_ref()) {
                    (Type::Int(s), Type::Int(_)) => {
                        if src_tail == dst_tail {
                            v
                        } else if src_tail.bits() > dst_tail.bits() {
                            self.builder.ins().ireduce(dst_tail, v)
                        } else if s.signed {
                            self.builder.ins().sextend(dst_tail, v)
                        } else {
                            self.builder.ins().uextend(dst_tail, v)
                        }
                    }
                    (Type::Int(s), Type::CFloat(_)) => {
                        let v = if src_tail.bits() < 32 {
                            if s.signed {
                                self.builder.ins().sextend(types::I32, v)
                            } else {
                                self.builder.ins().uextend(types::I32, v)
                            }
                        } else {
                            v
                        };
                        if s.signed {
                            self.builder.ins().fcvt_from_sint(dst_tail, v)
                        } else {
                            self.builder.ins().fcvt_from_uint(dst_tail, v)
                        }
                    }
                    (Type::CFloat(_), Type::Int(t)) if op == SimdOp::FloatToIntProven => {
                        let converted = if t.signed {
                            self.builder.ins().fcvt_to_sint(types::I64, v)
                        } else {
                            self.builder.ins().fcvt_to_uint(types::I64, v)
                        };
                        if dst_tail == types::I64 {
                            converted
                        } else {
                            self.builder.ins().ireduce(dst_tail, converted)
                        }
                    }
                    (Type::CFloat(_), Type::Int(t)) => {
                        let v = if t.signed {
                            self.builder.ins().fcvt_to_sint_sat(types::I64, v)
                        } else {
                            self.builder.ins().fcvt_to_uint_sat(types::I64, v)
                        };
                        if t.bits == 64 {
                            v
                        } else {
                            let (min, max) = t.limits();
                            let hi = self.builder.ins().iconst(types::I64, max as i64);
                            let above = self.builder.ins().icmp(
                                if t.signed {
                                    IntCC::SignedGreaterThan
                                } else {
                                    IntCC::UnsignedGreaterThan
                                },
                                v,
                                hi,
                            );
                            let capped = self.builder.ins().select(above, hi, v);
                            let capped = if t.signed {
                                let lo = self.builder.ins().iconst(types::I64, min as i64);
                                let below =
                                    self.builder.ins().icmp(IntCC::SignedLessThan, capped, lo);
                                self.builder.ins().select(below, lo, capped)
                            } else {
                                capped
                            };
                            self.builder.ins().ireduce(dst_tail, capped)
                        }
                    }
                    (Type::CFloat(_), Type::CFloat(_)) => {
                        if src_tail == dst_tail {
                            v
                        } else if src_tail.bits() < dst_tail.bits() {
                            self.builder.ins().fpromote(dst_tail, v)
                        } else {
                            self.builder.ins().fdemote(dst_tail, v)
                        }
                    }
                    _ => return Err(unsupported(span, "unsupported SIMD cast")),
                },
            };
            self.store(v, dest, (i as u32 * dst_tail.bytes()) as i32);
        }
        self.simd_clear_padding(dest, Self::simd_payload(&expr.ty, span)?, shape);
        if let Some(ty) = scalar(&expr.ty) {
            Ok(NativeValue::Scalar(self.load(ty, dest, 0)))
        } else {
            Ok(NativeValue::Aggregate(dest))
        }
    }

    fn simd_div_clamp_value(
        &mut self,
        op: crate::ir::SimdOp,
        args: &[Expr],
        expr: &Expr,
    ) -> Result<NativeValue, Diagnostic> {
        use crate::ir::SimdOp;
        let span = expr.span;
        let Type::Simd(l, n) = &expr.ty else {
            return Err(unsupported(span, "invalid SIMD arithmetic shape"));
        };
        let Type::Int(int) = l.as_ref() else {
            return Err(unsupported(span, "expected integer lanes"));
        };
        let mut inputs = Vec::new();
        for arg in args {
            inputs.push(self.simd_buffer(arg)?);
        }
        let tail = Self::simd_tail_type(&expr.ty, span)?;
        let shape = layout(&expr.ty, span)?;
        let dest = self.temporary(shape);
        for i in 0..*n {
            let offset = (i as u32 * tail.bytes()) as i32;
            let a = self.load(tail, inputs[0], offset);
            let b = self.load(tail, inputs[1], offset);
            if matches!(op, SimdOp::AddOr | SimdOp::SubOr | SimdOp::MulOr) {
                let (value, overflow) = match (int.signed, op) {
                    (true, SimdOp::AddOr) => self.builder.ins().sadd_overflow(a, b),
                    (true, SimdOp::SubOr) => self.builder.ins().ssub_overflow(a, b),
                    (true, SimdOp::MulOr) => self.builder.ins().smul_overflow(a, b),
                    (false, SimdOp::AddOr) => self.builder.ins().uadd_overflow(a, b),
                    (false, SimdOp::SubOr) => self.builder.ins().usub_overflow(a, b),
                    _ => self.builder.ins().umul_overflow(a, b),
                };
                let fallback = self.load(tail, inputs[2], offset);
                let result = self.builder.ins().select(overflow, fallback, value);
                self.store(result, dest, offset);
                continue;
            }
            if matches!(op, SimdOp::IntClamp | SimdOp::ClampOr) {
                let c = self.load(tail, inputs[2], offset);
                let below = self.builder.ins().icmp(
                    if int.signed {
                        IntCC::SignedLessThan
                    } else {
                        IntCC::UnsignedLessThan
                    },
                    a,
                    b,
                );
                let above = self.builder.ins().icmp(
                    if int.signed {
                        IntCC::SignedGreaterThan
                    } else {
                        IntCC::UnsignedGreaterThan
                    },
                    a,
                    c,
                );
                let hi = self.builder.ins().select(above, c, a);
                let result = self.builder.ins().select(below, b, hi);
                let result = if op == SimdOp::ClampOr {
                    let bad = self.builder.ins().icmp(
                        if int.signed {
                            IntCC::SignedGreaterThan
                        } else {
                            IntCC::UnsignedGreaterThan
                        },
                        b,
                        c,
                    );
                    let fallback = self.load(tail, inputs[3], offset);
                    self.builder.ins().select(bad, fallback, result)
                } else {
                    result
                };
                self.store(result, dest, offset);
                continue;
            }
            let next = if matches!(op, SimdOp::DivOr | SimdOp::RemOr) {
                let fallback = self.load(tail, inputs[2], offset);
                self.store(fallback, dest, offset);
                let nonzero = self.builder.ins().icmp_imm_u(IntCC::NotEqual, b, 0);
                let safe = if int.signed {
                    let min =
                        self.builder
                            .ins()
                            .icmp_imm_s(IntCC::NotEqual, a, int.limits().0 as i64);
                    let not_neg1 = self.builder.ins().icmp_imm_s(IntCC::NotEqual, b, -1);
                    let overflow_safe = self.builder.ins().bor(min, not_neg1);
                    self.builder.ins().band(nonzero, overflow_safe)
                } else {
                    nonzero
                };
                let access = self.builder.create_block();
                let next = self.builder.create_block();
                self.builder.ins().brif(safe, access, &[], next, &[]);
                self.builder.switch_to_block(access);
                self.builder.seal_block(access);
                Some(next)
            } else {
                None
            };
            let div = matches!(op, SimdOp::ProvenDiv | SimdOp::DivOr);
            let result = match (int.signed, div) {
                (true, true) => self.builder.ins().sdiv(a, b),
                (true, false) => self.builder.ins().srem(a, b),
                (false, true) => self.builder.ins().udiv(a, b),
                (false, false) => self.builder.ins().urem(a, b),
            };
            self.store(result, dest, offset);
            if let Some(next) = next {
                self.builder.ins().jump(next, &[]);
                self.builder.switch_to_block(next);
                self.builder.seal_block(next);
            }
        }
        self.simd_clear_padding(dest, Self::simd_payload(&expr.ty, span)?, shape);
        if let Some(t) = scalar(&expr.ty) {
            Ok(NativeValue::Scalar(self.load(t, dest, 0)))
        } else {
            Ok(NativeValue::Aggregate(dest))
        }
    }

    fn simd_bit_reduce_value(
        &mut self,
        op: crate::ir::SimdOp,
        arg: &Expr,
        expr: &Expr,
    ) -> Result<NativeValue, Diagnostic> {
        use crate::ir::SimdOp;
        let span = expr.span;
        let Type::Simd(lane, n) = &arg.ty else {
            return Err(unsupported(span, "invalid integer SIMD input"));
        };
        let Type::Int(int) = lane.as_ref() else {
            return Err(unsupported(span, "expected integer lanes"));
        };
        let tail = Self::simd_tail_type(&arg.ty, span)?;
        let vector = if scalar(&arg.ty).is_some() {
            Some(self.scalar_value(arg)?)
        } else {
            None
        };
        let buffer = if vector.is_none() {
            Some(self.simd_buffer(arg)?)
        } else {
            None
        };
        let get = |this: &mut Self, i: usize| {
            if let Some(v) = vector {
                this.builder.ins().extractlane(v, i as u8)
            } else {
                this.load(tail, buffer.unwrap(), (i as u32 * tail.bytes()) as i32)
            }
        };
        if op.is_reduce_integer() {
            let mut acc = get(self, 0);
            for i in 1..*n {
                let value = get(self, i);
                acc = match op {
                    SimdOp::ReduceSum => self.builder.ins().iadd(acc, value),
                    SimdOp::ReduceProduct => self.builder.ins().imul(acc, value),
                    SimdOp::ReduceAnd => self.builder.ins().band(acc, value),
                    SimdOp::ReduceOr => self.builder.ins().bor(acc, value),
                    SimdOp::ReduceXor => self.builder.ins().bxor(acc, value),
                    SimdOp::ReduceMin | SimdOp::ReduceMax => {
                        let cmp = match (int.signed, op == SimdOp::ReduceMin) {
                            (true, true) => IntCC::SignedLessThan,
                            (true, false) => IntCC::SignedGreaterThan,
                            (false, true) => IntCC::UnsignedLessThan,
                            (false, false) => IntCC::UnsignedGreaterThan,
                        };
                        let keep = self.builder.ins().icmp(cmp, acc, value);
                        self.builder.ins().select(keep, acc, value)
                    }
                    _ => unreachable!(),
                };
            }
            return Ok(NativeValue::Scalar(acc));
        }
        let shape = layout(&expr.ty, span)?;
        let output_tail = Self::simd_tail_type(&expr.ty, span)?;
        let dest = self.temporary(shape);
        for i in 0..*n {
            let v = get(self, i);
            let mut result = match op {
                SimdOp::CountOnes => self.builder.ins().popcnt(v),
                SimdOp::CountZeros => {
                    let c = self.builder.ins().popcnt(v);
                    let width = self.builder.ins().iconst(tail, int.bits as i64);
                    self.builder.ins().isub(width, c)
                }
                SimdOp::LeadingZeros => self.builder.ins().clz(v),
                SimdOp::TrailingZeros => self.builder.ins().ctz(v),
                SimdOp::LeadingOnes => {
                    let v = self.builder.ins().bnot(v);
                    self.builder.ins().clz(v)
                }
                SimdOp::TrailingOnes => {
                    let v = self.builder.ins().bnot(v);
                    self.builder.ins().ctz(v)
                }
                SimdOp::ReverseBits => self.builder.ins().bitrev(v),
                SimdOp::SwapBytes if int.bits == 8 => v,
                SimdOp::SwapBytes => self.builder.ins().bswap(v),
                _ => return Err(unsupported(span, "invalid bit transform")),
            };
            let ty = self.builder.func.dfg.value_type(result);
            if ty.bits() < output_tail.bits() {
                result = self.builder.ins().uextend(output_tail, result);
            } else if ty.bits() > output_tail.bits() {
                result = self.builder.ins().ireduce(output_tail, result);
            }
            self.store(result, dest, (i as u32 * output_tail.bytes()) as i32);
        }
        self.simd_clear_padding(dest, Self::simd_payload(&expr.ty, span)?, shape);
        if let Some(ty) = scalar(&expr.ty) {
            Ok(NativeValue::Scalar(self.load(ty, dest, 0)))
        } else {
            Ok(NativeValue::Aggregate(dest))
        }
    }

    fn simd_extended_integer(
        &mut self,
        op: crate::ir::SimdOp,
        lane: &Type,
        values: &[Value],
        span: Span,
    ) -> Result<Value, Diagnostic> {
        use crate::ir::SimdOp;
        let Type::Int(int) = lane else {
            return Err(unsupported(span, "invalid extended integer lane"));
        };
        let a = values[0];
        let b = values.get(1).copied();
        let ty = self.builder.func.dfg.value_type(a);
        let variable = matches!(
            op,
            SimdOp::WrappingShl
                | SimdOp::WrappingShr
                | SimdOp::BitRotateLeft
                | SimdOp::BitRotateRight
        );
        let saturation = matches!(op, SimdOp::SaturatingAdd | SimdOp::SaturatingSub);
        if ty.is_vector() && (variable || (saturation && int.bits > 16)) {
            let mut out = a;
            for i in 0..ty.lane_count() {
                let a = self.builder.ins().extractlane(a, i as u8);
                let b = b.map(|b| self.builder.ins().extractlane(b, i as u8));
                let args = if let Some(b) = b { vec![a, b] } else { vec![a] };
                let v = self.simd_extended_integer(op, lane, &args, span)?;
                out = self.builder.ins().insertlane(out, v, i as u8);
            }
            return Ok(out);
        }
        let scalar_ty = ty.lane_type();
        let constant = |this: &mut Self, n: i128| {
            let v = this.builder.ins().iconst(scalar_ty, n as i64);
            if ty.is_vector() {
                this.builder.ins().splat(ty, v)
            } else {
                v
            }
        };
        let choose = |this: &mut Self, cond: Value, x: Value, y: Value| {
            if ty.is_vector() {
                this.builder.ins().bitselect(cond, x, y)
            } else {
                this.builder.ins().select(cond, x, y)
            }
        };
        let signed = int.signed;
        let (min, max) = int.limits();
        Ok(match op {
            SimdOp::BitNot => self.builder.ins().bnot(a),
            SimdOp::WrappingNeg => self.builder.ins().ineg(a),
            SimdOp::IntAbsDiff => {
                let b = b.unwrap();
                let lt = self.builder.ins().icmp(
                    if signed {
                        IntCC::SignedLessThan
                    } else {
                        IntCC::UnsignedLessThan
                    },
                    a,
                    b,
                );
                let ab = self.builder.ins().isub(a, b);
                let ba = self.builder.ins().isub(b, a);
                choose(self, lt, ba, ab)
            }
            SimdOp::IntSignum => {
                let zero = constant(self, 0);
                let one = constant(self, 1);
                let minus = constant(self, -1);
                let lt = self.builder.ins().icmp(IntCC::SignedLessThan, a, zero);
                let gt = self.builder.ins().icmp(IntCC::SignedGreaterThan, a, zero);
                let pos = choose(self, gt, one, zero);
                choose(self, lt, minus, pos)
            }
            SimdOp::WrappingAbs | SimdOp::SaturatingNeg | SimdOp::SaturatingAbs => {
                let neg = self.builder.ins().ineg(a);
                let zero = constant(self, 0);
                let result = if op == SimdOp::SaturatingNeg {
                    neg
                } else {
                    let is_neg = self.builder.ins().icmp(IntCC::SignedLessThan, a, zero);
                    choose(self, is_neg, neg, a)
                };
                if op == SimdOp::WrappingAbs {
                    result
                } else {
                    let low = constant(self, min);
                    let high = constant(self, max);
                    let bad = self.builder.ins().icmp(IntCC::Equal, a, low);
                    choose(self, bad, high, result)
                }
            }
            SimdOp::IntMin | SimdOp::IntMax => {
                let b = b.unwrap();
                let cmp = match (signed, op == SimdOp::IntMin) {
                    (true, true) => IntCC::SignedLessThan,
                    (true, false) => IntCC::SignedGreaterThan,
                    (false, true) => IntCC::UnsignedLessThan,
                    (false, false) => IntCC::UnsignedGreaterThan,
                };
                let c = self.builder.ins().icmp(cmp, a, b);
                choose(self, c, a, b)
            }
            SimdOp::SaturatingAdd | SimdOp::SaturatingSub if ty.is_vector() => {
                let b = b.unwrap();
                match (signed, op == SimdOp::SaturatingAdd) {
                    (true, true) => self.builder.ins().sadd_sat(a, b),
                    (true, false) => self.builder.ins().ssub_sat(a, b),
                    (false, true) => self.builder.ins().uadd_sat(a, b),
                    (false, false) => self.builder.ins().usub_sat(a, b),
                }
            }
            SimdOp::SaturatingAdd | SimdOp::SaturatingSub => {
                let b = b.unwrap();
                let add = op == SimdOp::SaturatingAdd;
                let (result, overflow) = match (signed, add) {
                    (true, true) => self.builder.ins().sadd_overflow(a, b),
                    (true, false) => self.builder.ins().ssub_overflow(a, b),
                    (false, true) => self.builder.ins().uadd_overflow(a, b),
                    (false, false) => self.builder.ins().usub_overflow(a, b),
                };
                let low = constant(self, min);
                let high = constant(self, max);
                let cap = if signed {
                    let zero = constant(self, 0);
                    let neg = self.builder.ins().icmp(IntCC::SignedLessThan, a, zero);
                    self.builder.ins().select(neg, low, high)
                } else if add {
                    high
                } else {
                    low
                };
                self.builder.ins().select(overflow, cap, result)
            }
            SimdOp::WrappingShl
            | SimdOp::WrappingShr
            | SimdOp::BitRotateLeft
            | SimdOp::BitRotateRight => {
                let k = self
                    .builder
                    .ins()
                    .band_imm_u(b.unwrap(), (int.bits - 1) as i64);
                match op {
                    SimdOp::WrappingShl => self.builder.ins().ishl(a, k),
                    SimdOp::WrappingShr if signed => self.builder.ins().sshr(a, k),
                    SimdOp::WrappingShr => self.builder.ins().ushr(a, k),
                    SimdOp::BitRotateLeft => self.builder.ins().rotl(a, k),
                    SimdOp::BitRotateRight => self.builder.ins().rotr(a, k),
                    _ => unreachable!(),
                }
            }
            _ => return Err(unsupported(span, "invalid extended integer operation")),
        })
    }

    fn simd_chunk(
        &mut self,
        op: crate::ir::SimdOp,
        lane: &Type,
        args: &[Value],
        span: Span,
    ) -> Result<Value, Diagnostic> {
        use crate::ir::SimdOp;
        if let (SimdOp::PtrAddr|SimdOp::PtrFromAddrUnproven,[value])=(op,args){return Ok(*value);}
        if let (SimdOp::PtrIsNull,[value])=(op,args){
            let ty=self.builder.func.dfg.value_type(*value);
            let zero=if ty.is_vector(){
                let z=self.builder.ins().iconst(types::I64,0);
                self.builder.ins().splat(ty,z)
            }else{self.builder.ins().iconst(ty,0)};
            let result=self.builder.ins().icmp(IntCC::Equal,*value,zero);
            if ty.is_vector(){return Ok(result);}
            let b=self.builder.ins().uextend(types::I64,result);
            return Ok(self.builder.ins().ineg(b));
        }
        if let (SimdOp::Compare(op), [lhs, rhs]) = (op, args) {
            let input = self.builder.func.dfg.value_type(*lhs);
            let result = self.scalar_binary(op, *lhs, *rhs, lane, span)?;
            if input.is_vector() {
                return Ok(result);
            }
            // Scalar comparisons produce 0/1. Masks need canonical all-ones lanes.
            let mask = ir::Type::int(input.bits() as u16)
                .ok_or_else(|| unsupported(span, "invalid mask lane"))?;
            let value = if self.builder.func.dfg.value_type(result) == mask {
                result
            } else {
                self.builder.ins().uextend(mask, result)
            };
            return Ok(self.builder.ins().ineg(value));
        }
        let result = match (op, args) {
            (SimdOp::FloatSqrt, [a]) => self.builder.ins().sqrt(*a),
            (SimdOp::FloatToDegrees | SimdOp::FloatToRadians, [a]) => {
                let ty = self.builder.func.dfg.value_type(*a);
                let degrees = op == SimdOp::FloatToDegrees;
                let v = if ty.lane_type() == types::F32 {
                    self.builder.ins().f32const(Ieee32::with_bits(
                        if degrees {
                            1f32.to_degrees()
                        } else {
                            1f32.to_radians()
                        }
                        .to_bits(),
                    ))
                } else {
                    self.builder.ins().f64const(Ieee64::with_bits(
                        if degrees {
                            1f64.to_degrees()
                        } else {
                            1f64.to_radians()
                        }
                        .to_bits(),
                    ))
                };
                let v = if ty.is_vector() {
                    self.builder.ins().splat(ty, v)
                } else {
                    v
                };
                self.builder.ins().fmul(*a, v)
            }
            (SimdOp::FloatAbs, [a]) => self.builder.ins().fabs(*a),
            (SimdOp::FloatNeg, [a]) => self.builder.ins().fneg(*a),
            (SimdOp::FloatCopySign, [a, b]) => {
                let ty = self.builder.func.dfg.value_type(*a);
                if !ty.is_vector() {
                    self.builder.ins().fcopysign(*a, *b)
                } else {
                    let bits = if ty == types::F32X4 {
                        types::I32X4
                    } else {
                        types::I64X2
                    };
                    let scalar = bits.lane_type();
                    let sign = self
                        .builder
                        .ins()
                        .iconst(scalar, (1u64 << (scalar.bits() - 1)) as i64);
                    let sign = self.builder.ins().splat(bits, sign);
                    let a = self.builder.ins().bitcast(bits, MemFlagsData::new(), *a);
                    let b = self.builder.ins().bitcast(bits, MemFlagsData::new(), *b);
                    let result = self.builder.ins().bitselect(sign, b, a);
                    self.builder.ins().bitcast(ty, MemFlagsData::new(), result)
                }
            }
            (SimdOp::FloatRecip, [a]) => {
                let ty = self.builder.func.dfg.value_type(*a);
                let one = if ty.lane_type() == types::F32 {
                    self.builder
                        .ins()
                        .f32const(Ieee32::with_bits(1f32.to_bits()))
                } else {
                    self.builder
                        .ins()
                        .f64const(Ieee64::with_bits(1f64.to_bits()))
                };
                let one = if ty.is_vector() {
                    self.builder.ins().splat(ty, one)
                } else {
                    one
                };
                self.builder.ins().fdiv(one, *a)
            }
            (SimdOp::MaskAny | SimdOp::MaskAll, [mask])
                if !self.builder.func.dfg.value_type(*mask).is_vector() =>
            {
                self.builder.ins().icmp_imm_u(IntCC::NotEqual, *mask, 0)
            }
            (SimdOp::MaskAny, [mask]) => self.builder.ins().vany_true(*mask),
            (SimdOp::MaskAll, [mask]) => self.builder.ins().vall_true(*mask),
            (SimdOp::MaskNot, [mask]) => self.builder.ins().bnot(*mask),
            (SimdOp::MaskAnd, [a, b]) => self.builder.ins().band(*a, *b),
            (SimdOp::MaskOr, [a, b]) => self.builder.ins().bor(*a, *b),
            (SimdOp::MaskXor, [a, b]) => self.builder.ins().bxor(*a, *b),
            (SimdOp::MaskClamp | SimdOp::MaskClampOr, [x,lo,hi,..]) => {
                let lower=self.builder.ins().bor(*x,*lo);
                let ordered=self.builder.ins().band(lower,*hi);
                if op==SimdOp::MaskClampOr{
                    let not_hi=self.builder.ins().bnot(*hi);
                    let invalid=self.builder.ins().band(*lo,not_hi);
                    self.builder.ins().bitselect(invalid,args[3],ordered)
                }else{ordered}
            }
            (SimdOp::MaskSelect, [m, l, r]) => {
                let (m, l, r) = (*m, *l, *r);
                let bits = self.builder.func.dfg.value_type(m);
                let ty = self.builder.func.dfg.value_type(l);
                if !bits.is_vector() {
                    let condition = self.builder.ins().icmp_imm_u(IntCC::NotEqual, m, 0);
                    return Ok(self.builder.ins().select(condition, l, r));
                }
                let l = if ty == bits {
                    l
                } else {
                    self.builder.ins().bitcast(bits, MemFlagsData::new(), l)
                };
                let r = if ty == bits {
                    r
                } else {
                    self.builder.ins().bitcast(bits, MemFlagsData::new(), r)
                };
                let value = self.builder.ins().bitselect(m, l, r);
                if ty == bits {
                    value
                } else {
                    self.builder.ins().bitcast(ty, MemFlagsData::new(), value)
                }
            }
            (op, values) if op.is_extended_integer() => {
                self.simd_extended_integer(op, lane, values, span)?
            }
            (op, [lhs, rhs]) if op.is_integer_binary() => {
                let (lhs, rhs) = (*lhs, *rhs);
                let ty = self.builder.func.dfg.value_type(lhs);
                let result = match op {
                    SimdOp::WrappingAdd | SimdOp::ProvenAdd => self.builder.ins().iadd(lhs, rhs),
                    SimdOp::WrappingSub | SimdOp::ProvenSub => self.builder.ins().isub(lhs, rhs),
                    SimdOp::WrappingMul | SimdOp::ProvenMul if ty == types::I8X16 => {
                        packed_byte_product(self.builder, lhs, rhs)
                    }
                    SimdOp::WrappingMul | SimdOp::ProvenMul => self.builder.ins().imul(lhs, rhs),
                    SimdOp::BitAnd => self.builder.ins().band(lhs, rhs),
                    SimdOp::BitOr => self.builder.ins().bor(lhs, rhs),
                    SimdOp::BitXor => self.builder.ins().bxor(lhs, rhs),
                    _ => return Err(unsupported(span, "invalid integer SIMD operator")),
                };

                result
            }
            _ => return Err(unsupported(span, "invalid packed SIMD operation")),
        };
        Ok(result)
    }

    fn wide_float_binary(
        &mut self,
        op: BinOp,
        left: &Expr,
        right: &Expr,
        expr: &Expr,
    ) -> Result<NativeValue, Diagnostic> {
        let Type::Simd(lane, _) = &expr.ty else {
            return Err(unsupported(expr.span, "invalid SIMD binary result"));
        };
        let lhs = self.simd_snapshot(left)?;
        let rhs = self.simd_snapshot(right)?;
        let shape = layout(&expr.ty, expr.span)?;
        let dest = self.temporary(shape);
        let packed_ty = Self::vector_chunk_type(&expr.ty, expr.span)?;
        let tail_ty = Self::simd_tail_type(&expr.ty, expr.span)?;
        let payload = Self::simd_payload(&expr.ty, expr.span)?;
        let full = payload / 16 * 16;
        for offset in (0..full)
            .step_by(16)
            .chain((full..payload).step_by(tail_ty.bytes() as usize))
        {
            let ty = if offset < full { packed_ty } else { tail_ty };
            let a = self.load(ty, lhs, offset as i32);
            let b = self.load(ty, rhs, offset as i32);
            let value = self.scalar_binary(op, a, b, lane, expr.span)?;
            self.store(value, dest, offset as i32);
        }
        self.simd_clear_padding(dest, payload, shape);
        Ok(NativeValue::Aggregate(dest))
    }

    fn scalar_float_round(&mut self, op: crate::ir::SimdOp, a: Value, width:u8) -> Value {
        use crate::ir::SimdOp;
        let lane=if width==32 {types::F32} else {types::F64};
        let bits=ir::Type::int(width as u16).unwrap();
        let sign=1u64<<(width-1);
        let (mant, bias) = if width == 32 { (23, 127) } else { (52, 1023) };
        let raw = self.builder.ins().bitcast(bits, MemFlagsData::new(), a);
        let sign_bits = self.builder.ins().band_imm_u(raw, sign as i64);
        let mag = self.builder.ins().band_imm_u(raw, (!sign) as i64);
        let exp = self.builder.ins().ushr_imm_u(mag, mant);
        let negative = self.builder.ins().icmp_imm_u(IntCC::NotEqual, sign_bits, 0);
        let positive = self.builder.ins().icmp_imm_u(IntCC::Equal, sign_bits, 0);
        let nonzero = self.builder.ins().icmp_imm_u(IntCC::NotEqual, mag, 0);
        let zero = self.builder.ins().iconst(bits, 0);
        let one = self.builder.ins().iconst(bits, (bias as i64) << mant);
        let half = ((bias as i64) - 1) << mant;
        let small_inc = match op {
            SimdOp::FloatFloor => self.builder.ins().band(nonzero, negative),
            SimdOp::FloatCeil => self.builder.ins().band(nonzero, positive),
            SimdOp::FloatRound => self.builder.ins().icmp_imm_u(
                IntCC::UnsignedGreaterThanOrEqual,
                mag,
                half,
            ),
            SimdOp::FloatRoundTiesEven => {
                self.builder
                    .ins()
                    .icmp_imm_u(IntCC::UnsignedGreaterThan, mag, half)
            }
            _ => self.builder.ins().iconst(types::I8, 0),
        };
        let small_mag = self.builder.ins().select(small_inc, one, zero);
        // The dynamic shift is only meaningful for 1 <= count <= mant.
        // CLIF shifts are modulo-width; only the normal-range result is selected.
        let threshold = self.builder.ins().iconst(bits, (bias + mant) as i64);
        let count = self.builder.ins().isub(threshold, exp);
        let one_int = self.builder.ins().iconst(bits, 1);
        let unit = self.builder.ins().ishl(one_int, count);
        let mask = self.builder.ins().iadd_imm_s(unit, -1);
        let rem = self.builder.ins().band(mag, mask);
        let base = self.builder.ins().band_not(mag, mask);
        let hf = self.builder.ins().ushr_imm_u(unit, 1);
        let rem_nz = self.builder.ins().icmp_imm_u(IntCC::NotEqual, rem, 0);
        let inc = match op {
            SimdOp::FloatFloor => self.builder.ins().band(rem_nz, negative),
            SimdOp::FloatCeil => self.builder.ins().band(rem_nz, positive),
            SimdOp::FloatRound => {
                self.builder
                    .ins()
                    .icmp(IntCC::UnsignedGreaterThanOrEqual, rem, hf)
            }
            SimdOp::FloatRoundTiesEven => {
                let gt = self.builder.ins().icmp(IntCC::UnsignedGreaterThan, rem, hf);
                let eq = self.builder.ins().icmp(IntCC::Equal, rem, hf);
                let odd = self.builder.ins().band(base, unit);
                let odd = self.builder.ins().icmp_imm_u(IntCC::NotEqual, odd, 0);
                let tie = self.builder.ins().band(eq, odd);
                self.builder.ins().bor(gt, tie)
            }
            _ => self.builder.ins().iconst(types::I8, 0),
        };
        let increment = self.builder.ins().select(inc, unit, zero);
        let rounded = self.builder.ins().iadd(base, increment);
        let small =
            self.builder
                .ins()
                .icmp_imm_u(IntCC::UnsignedLessThan, exp, bias as i64);
        let rounded = self.builder.ins().select(small, small_mag, rounded);
        let large =
            self.builder
                .ins()
                .icmp(IntCC::UnsignedGreaterThanOrEqual, exp, threshold);
        let rounded = self.builder.ins().select(large, mag, rounded);
        let rounded = self.builder.ins().bor(rounded, sign_bits);
        let rounded = self
            .builder
            .ins()
            .bitcast(lane, MemFlagsData::new(), rounded);
        if op == SimdOp::FloatFract {
            self.builder.ins().fsub(a, rounded)
        } else {
            rounded
        }
    }

    fn value_other(&mut self, expr: &Expr) -> Result<NativeValue, Diagnostic> {
        let span = expr.span;
        let result = match &expr.kind {
            E::Simd(op, args) => {
                use crate::ir::SimdOp::*;
                if let [arg]=args.as_slice()
                    && matches!(expr.ty, Type::CFloat(_) | Type::Bool)
                    && let Type::CFloat(width)=arg.ty
                {
                    let a=self.scalar_value(arg)?;
                    let value=match op {
                        FloatSqrt=>self.builder.ins().sqrt(a),
                        FloatAbs=>self.builder.ins().fabs(a),
                        FloatTrunc|FloatFloor|FloatCeil|FloatRound|FloatRoundTiesEven|FloatFract=>
                            self.scalar_float_round(*op,a,width),
                        FloatIsNan|FloatIsFinite|FloatIsInfinite|FloatIsSignPositive|FloatIsSignNegative=>{
                            let bits=ir::Type::int(width as u16).unwrap();
                            let raw=self.builder.ins().bitcast(bits,MemFlagsData::new(),a);
                            let mag=if width==32 {0x7fffffffu64} else {0x7fffffffffffffffu64};
                            let exponent=if width==32 {0x7f800000u64} else {0x7ff0000000000000u64};
                            let sign=1u64<<(width-1);
                            let (mask,cc,bound)=match op {
                                FloatIsNan=>(mag,IntCC::UnsignedGreaterThan,exponent),
                                FloatIsFinite=>(mag,IntCC::UnsignedLessThan,exponent),
                                FloatIsInfinite=>(mag,IntCC::Equal,exponent),
                                FloatIsSignPositive=>(sign,IntCC::Equal,0),
                                FloatIsSignNegative=>(sign,IntCC::NotEqual,0),
                                _=>unreachable!(),
                            };
                            let raw=self.builder.ins().band_imm_u(raw,mask as i64);
                            self.builder.ins().icmp_imm_u(cc,raw,bound as i64)
                        }
                        _=>return Err(unsupported(span,"invalid scalar floating operation")),
                    };
                    return Ok(NativeValue::Scalar(value));
                }
                return self.simd_value(*op, args, expr);
            }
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
            E::AssetBytes(bytes) => {
                let symbol = super::plan::asset_symbol(bytes);
                let id = *self.assets.get(&symbol).ok_or_else(|| unsupported(span,"file asset missing from verified native closure"))?;
                let location = self.module.declare_data_in_func(id, self.builder.func);
                let data = self.builder.ins().symbol_value(types::I64, location);
                let len = self.builder.ins().iconst(types::I64, bytes.len() as i64);
                return Ok(NativeValue::Pair(data, len));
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
            E::FillArray(count,initializer) => return self.fill_array(expr,count,initializer),
            E::CopySlice(source) => return self.copy_slice(expr, source),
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
            E::Field(base, field) if *field != 0
                && base.ty.needs_drop()
                && matches!(&base.ty, Type::Record(record) if record.enum_payloads.is_some()) => {
                // Match the verifier's full parent move before extracting the
                // proven active variant from the independent snapshot.
                let address = self.value(base)?.address(base.span)?;
                let offset = layout::field_offset(&base.ty, *field, span)?;
                let field = self.offset(address, offset);
                return self.read(Place::Address(field), &expr.ty, span);
            }
            E::Field(base, field) if expr.ty.needs_drop()
                && matches!(base.kind,E::Local(_))
                && matches!(&base.ty, Type::Record(record) if record.enum_payloads.is_none()
                    && record.fields.iter().enumerate().all(|(i,f)| i==*field || f.ty.is_copy())) => {
                let address=self.value(base)?.address(base.span)?;
                let offset=layout::field_offset(&base.ty,*field,span)?;
                let field=self.offset(address,offset);
                return self.read(Place::Address(field),&expr.ty,span);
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
                    WrapAdd => instructions.iadd(left, right),
                    WrapSub => instructions.isub(left, right),
                    WrapMul => instructions.imul(left, right),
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
            E::DataClear(array) => return self.data_clear(array,span),
            E::DataTruncate(array,length)=>return self.data_truncate(array,length,span),
            E::DataRemove(array,index)=>return self.data_remove(array,index,&expr.ty,span),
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
                let (Type::Inline(_, len) | Type::Simd(_, len)) = inner.as_ref() else {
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
        if Self::wide_vector(&expr.ty) {
            return self.wide_float_binary(op, left, right, expr);
        }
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
            BinOp::Eq | BinOp::Ne if left.ty == Type::String => {
                let NativeValue::Pair(a,n)=self.value(left)? else {return Err(unsupported(left.span,"text equality expects a view"));};
                let NativeValue::Pair(b,m)=self.value(right)? else {return Err(unsupported(right.span,"text equality expects a view"));};
                let same_len=self.builder.ins().icmp(IntCC::Equal,n,m);
                let length_ok=self.builder.create_block();
                let compare=self.builder.create_block();
                let join=self.builder.create_block();
                let result=self.builder.append_block_param(join,types::I8);
                let no=self.builder.ins().iconst(types::I8,i64::from(op==BinOp::Ne));
                let yes=self.builder.ins().iconst(types::I8,i64::from(op==BinOp::Eq));
                self.builder.ins().brif(same_len,length_ok,&[],join,&[ir::BlockArg::Value(no)]);
                self.builder.switch_to_block(length_ok);self.builder.seal_block(length_ok);
                let empty=self.builder.ins().icmp_imm_u(IntCC::Equal,n,0);
                self.builder.ins().brif(empty,join,&[ir::BlockArg::Value(yes)],compare,&[]);
                self.builder.switch_to_block(compare);self.builder.seal_block(compare);
                let mut signature=self.module.make_signature();
                signature.params.extend([AbiParam::new(types::I64);3]);
                signature.returns.push(AbiParam::new(types::I32));
                let id=self.module.declare_function("memcmp",Linkage::Import,&signature).map_err(|error|backend_error(expr.span,error))?;
                let callee=self.module.declare_func_in_func(id,self.builder.func);
                let call=self.builder.ins().call(callee,&[a,b,n]);
                let compared=self.builder.inst_results(call)[0];
                let condition=if op==BinOp::Eq {IntCC::Equal}else{IntCC::NotEqual};
                let equal=self.builder.ins().icmp_imm_u(condition,compared,0);
                self.builder.ins().jump(join,&[ir::BlockArg::Value(equal)]);
                self.builder.switch_to_block(join);self.builder.seal_block(join);
                Ok(NativeValue::Scalar(result))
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
            // Integer literal strength reduction is exact after Hue's verifier
            // has established the arithmetic domain. Evaluate the nonliteral
            // operand once; signed / and % round toward zero, not toward -inf.
            BinOp::Mul | BinOp::Div | BinOp::Rem
                if matches!(&left.ty, Type::Int(_)) =>
            {
                let Type::Int(int) = left.ty else { unreachable!() };
                let literal_power = |e: &Expr| match e.kind {
                    E::Int(n) if n.is_power_of_two()
                        && n.trailing_zeros() < u32::from(int.bits)
                        && (!int.signed || n.trailing_zeros() < u32::from(int.bits)-1) => Some(n),
                    _ => None,
                };
                let power = literal_power(right).map(|n| (left,n))
                    .or_else(|| if op==BinOp::Mul {literal_power(left).map(|n|(right,n))}else{None});
                if let Some((operand,power))=power {
                    let x=self.scalar_value(operand)?;
                    let shift=i64::from(power.trailing_zeros());
                    let ty=self.builder.func.dfg.value_type(x);
                    let ins=&mut self.builder;
                    let result=if power==1 {
                        if op==BinOp::Rem {ins.ins().iconst(ty,0)}else{x}
                    } else if op==BinOp::Mul {
                        let k=ins.ins().iconst(ty,shift);
                        ins.ins().ishl(x,k)
                    } else if !int.signed {
                        let constant=ins.ins().iconst(ty,if op==BinOp::Div {shift}else{(power-1) as i64});
                        if op==BinOp::Div {ins.ins().ushr(x,constant)}else{ins.ins().band(x,constant)}
                    } else {
                        let sign_shift=ins.ins().iconst(ty,i64::from(int.bits)-1);
                        let sign=ins.ins().sshr(x,sign_shift);
                        let mask=ins.ins().iconst(ty,(power-1) as i64);
                        let bias=ins.ins().band(sign,mask);
                        let adjusted=ins.ins().iadd(x,bias);
                        let k=ins.ins().iconst(ty,shift);
                        let quotient=ins.ins().sshr(adjusted,k);
                        if op==BinOp::Div {quotient}else{
                            let product=ins.ins().ishl(quotient,k);
                            ins.ins().isub(x,product)
                        }
                    };
                    Ok(NativeValue::Scalar(result))
                } else {
                    let values=(self.scalar_value(left)?,self.scalar_value(right)?);
                    Ok(NativeValue::Scalar(self.scalar_binary(op,values.0,values.1,&left.ty,expr.span)?))
                }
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
        if matches!(ty, Type::Simd(lane, _) if matches!(&**lane, Type::CFloat(_))) {
            let ins = self.builder.ins();
            return Ok(match op {
                BinOp::Add => ins.fadd(left, right),
                BinOp::Sub => ins.fsub(left, right),
                BinOp::Mul => ins.fmul(left, right),
                BinOp::Div => ins.fdiv(left, right),
                _ => return Err(unsupported(span, "unsupported SIMD operator")),
            });
        }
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

    fn inline_memory_call(
        &mut self,
        args: &[Expr],
        inline: memory_inline::Inline<'_>,
        span: Span,
    ) -> Result<NativeValue, Diagnostic> {
        let f = inline.body;
        // Snapshot argument *values* left-to-right before entering the callee.
        // A pointer value still refers to the exact caller-owned memory; no
        // pointee loads are moved across the argument evaluation boundary.
        let mut values = Vec::with_capacity(args.len());
        for a in args {
            values.push(self.scalar_value(a)?);
        }
        let saved = std::mem::take(&mut self.storage);
        let allocator = self.allocator;
        let result = (|| {
            for l in &f.locals {
                self.local_storage(&l.ty, false, l.span)?;
            }
            for (id, (p, v)) in f.signature.params.iter().zip(values).enumerate() {
                self.write(Place::Local(id), &p.ty, NativeValue::Scalar(v), p.span)?;
            }
            let blocks: Vec<_> = f
                .blocks
                .iter()
                .map(|_| self.builder.create_block())
                .collect();
            let join = self.builder.create_block();
            let value =
                scalar(&f.signature.ret).map(|ty| self.builder.append_block_param(join, ty));
            self.builder.ins().jump(blocks[0], &[]);
            let mut pending = vec![0];
            let mut emitted = vec![false; blocks.len()];
            while let Some(id) = pending.pop() {
                if std::mem::replace(&mut emitted[id], true) {
                    continue;
                }
                self.builder.switch_to_block(blocks[id]);
                let b = &f.blocks[id];
                self.allocator = b.allocator;
                for i in &b.instructions {
                    self.instruction(&i.kind, f, i.span)?;
                }
                match &b.end {
                    Terminator::Goto(next) => {
                        self.builder.ins().jump(blocks[*next], &[]);
                        pending.push(*next);
                    }
                    Terminator::Branch { condition, yes, no } => {
                        self.branch_condition(condition, blocks[*yes], blocks[*no])?;
                        pending.extend([*no, *yes]);
                    }
                    Terminator::Return(e) => match self.value(e)? {
                        NativeValue::Unit if value.is_none() => {
                            self.builder.ins().jump(join, &[]);
                        }
                        NativeValue::Scalar(v) if value.is_some() => {
                            self.builder.ins().jump(join, &[v.into()]);
                        }
                        _ => {
                            return Err(unsupported(
                                span,
                                "inline memory helper returned an incompatible value",
                            ));
                        }
                    },
                    _ => {
                        return Err(unsupported(
                            span,
                            "inline memory helper has unsupported control flow",
                        ));
                    }
                }
            }
            // Seal only inline CFG blocks, never the still-being-emitted caller.
            for (id, block) in blocks.into_iter().enumerate() {
                if emitted[id] {
                    self.builder.seal_block(block);
                }
            }
            self.builder.switch_to_block(join);
            self.builder.seal_block(join);
            Ok(value.map_or(NativeValue::Unit, NativeValue::Scalar))
        })();
        self.storage = saved;
        self.allocator = allocator;
        result
    }

    fn call(
        &mut self,
        target: CallTarget,
        abi: &Abi,
        receiver: Option<Value>,
        args: &[Expr],
        span: Span,
        captured: Option<&mut Vec<NativeValue>>,
    ) -> Result<NativeValue, Diagnostic> {
        self.call_with_result(target, abi, receiver, args, span, captured, None)
    }

    fn call_with_result(
        &mut self,
        target: CallTarget,
        abi: &Abi,
        receiver: Option<Value>,
        args: &[Expr],
        span: Span,
        mut captured: Option<&mut Vec<NativeValue>>,
        fresh_result: Option<Value>,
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
            let address = fresh_result.unwrap_or_else(|| self.temporary(layout));
            arguments.push(address);
            Some(address)
        } else {
            None
        };
        arguments.extend(receiver);
        for (arg, repr) in args.iter().zip(params) {
            // A record/array expression or verified internal constructor has no
            // observable destination yet. Construct it directly into the caller's
            // by-value argument snapshot before evaluating any later argument.
            // Existing lvalues, indirect dispatch, and foreign ABIs keep the
            // ordinary copy/ABI path; no borrowing of caller storage is introduced.
            if captured.is_none()
                && matches!(&target, CallTarget::Direct(_))
                && abi.hue_compatible()
                && let AbiValue::Indirect(shape) = *repr
                && small_inline::plain_aggregate(&arg.ty)
                && matches!(&arg.kind, E::Record(_) | E::Array(_) | E::Call(..))
            {
                let dest = self.temporary(shape);
                if !self.value_into_fresh(arg, dest)? {
                    let value = self.value(arg)?;
                    self.write(Place::Address(dest), &arg.ty, value, arg.span)?;
                }
                arguments.push(dest);
                continue;
            }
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
                (AbiValue::Indirect(layout), NativeValue::HeapArray(fields)) => {
                    let dest=self.temporary(layout);
                    for (offset,value) in [0,8,16].into_iter().zip(fields) {self.store(value,dest,offset);}
                    arguments.push(dest);
                }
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
            AbiValue::Indirect(_) if abi.heap_array_result => {
                let address=result_address.unwrap();
                NativeValue::HeapArray([0,8,16].map(|offset|self.load(types::I64,address,offset)))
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
