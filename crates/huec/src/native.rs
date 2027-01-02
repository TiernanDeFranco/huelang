//! Native output for the strictly verified host runtime subset.

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, HashMap},
    fmt::Write,
    path::{Path, PathBuf},
    thread,
    time::Instant,
};

mod cranelift;
mod bulk_stack;
mod frame_reuse;
mod constant_tables;
#[doc(hidden)]
pub fn audit_stencil_artifact(path:&std::path::Path)->std::io::Result<(&'static str,u64,u64)>{cranelift::audit_stencil_artifact(path)}
mod hash_map;
mod object_cache;
mod optimizer;
mod owned_string;
mod plan;

// Verified native hosted Windows and Apple Silicon providers use private
// activation storage. Small locals use the call frame; unsupported targets
// retain the verifier's ordinary fixed backing.
fn virtual_stack_host(program: &plan::Program<'_>) -> bool {
    program.check.project.native_virtual_data_stacks()
}
fn virtual_stack_type(ty: &Type) -> bool {
    matches!(ty, Type::DataArray(item, count) if crate::layout::value(item)
        .is_some_and(|l| l.align <= 16 && l.size.saturating_mul(*count as u64) >= 65536))
}
/// Small arrays really live in the call frame, not in shared BSS. The
/// per-declaration and aggregate byte budgets leave room for ordinary native
/// locals and call depth. Every supported spill uses a private virtual region.
fn data_stack_placements(function:&Function, hosted:bool)->(BTreeSet<usize>,BTreeSet<usize>){
    let mut frame=BTreeSet::new();
    let mut virtuals=BTreeSet::new();
    if !hosted {return (frame,virtuals);}
    let mut frame_bytes=0u64;
    for (id,local) in function.locals.iter().enumerate(){
        let Some(layout)=crate::layout::activation_data_stack(&local.ty) else{continue};
        let bytes=layout.size;
        let rounded=(bytes+15)&!15;
        if bytes<=4096 && frame_bytes+rounded<=16384 {
            frame.insert(id);frame_bytes+=rounded;
        }else{virtuals.insert(id);}
    }
    (frame,virtuals)
}
fn uses_virtual_stack(program: &plan::Program<'_>) -> bool {
    virtual_stack_host(program) && program.functions.iter().any(|f|
        !data_stack_placements(f,true).1.is_empty())
}
mod shared;
mod utf8;

use crate::{
    Check, VerificationStatus,
    diag::{Diagnostic, Sources, Span},
    ffi::{CAbi, ForeignTrust, LinkKind},
    ir::{
        Expr, ExprKind as E, Function, InlineC, Instr, InstrKind as I, Int, Record, ScalarStatic,
        Signature, Terminator, Type,
    },
    resolve::TargetKind,
    syntax::{AssignOp, BinOp},
    target::FirmwareTarget,
};

pub struct NativeSource {
    pub header: String,
    pub units: Vec<String>,
    pub foreign_units: Vec<ForeignUnit>,
    pub reviewed_provider_object: Option<ReviewedProviderObject>,
    pub c_sources: Vec<(PathBuf, Span)>,
    pub ape_std_sources: BTreeSet<PathBuf>,
    pub links: Vec<NativeLibrary>,
    pub exports: Vec<String>,
    pub functions: usize,
    pub optimization_ms: f64,
    pub promoted_storage: usize,
    pub shared_count_pairs_elided: usize,
    /// Declared foreign result predicates guarded at direct native call sites.
    pub instrumented_postconditions: Vec<Span>,
    /// Local trust premises guarded in an instrumented native build.
    pub instrumented_local_trust: Vec<InstrumentedTrust>,
}

/// Exact object snapshot of a reached, explicitly approved native provider.
pub struct ReviewedProviderObject {
    pub symbol: String,
    pub bytes: Vec<u8>,
}

#[derive(Clone)]
pub struct InstrumentedTrust {
    pub span: Span,
    pub reason: String,
}

pub struct NativeLibrary {
    pub name: String,
    pub kind: LinkKind,
    pub span: Span,
    pub dll_name: Option<String>,
}

#[derive(Clone, Copy)]
pub struct Optimizations {
    /// Explicit host CPU specialization; portable baseline is the default.
    pub target_cpu: TargetCpu,
    /// Promote local storage whose address is unobservable.
    pub storage_elision: bool,
    /// Benchmark only: keep unused ordinary independent concrete functions.
    /// The native plan still optimizes and validates every retained body.
    pub retain_unused_verified: bool,
    /// Opt-in audit build. Never changes the verifier's assumptions.
    pub instrument_trust: bool,
}

impl Default for Optimizations {
    fn default() -> Self {
        Self {
            target_cpu: TargetCpu::Baseline,
            storage_elision: true,
            retain_unused_verified: false,
            instrument_trust: false,
        }
    }
}

/// Code-generation CPU selection is separate from proof semantics.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TargetCpu {
    #[default]
    Baseline,
    Native,
}

impl TargetCpu {
    pub fn supported(self) -> bool {
        self == Self::Baseline || cfg!(all(target_arch="x86_64",any(windows,target_os="linux")))
    }

    /// Common verified-at-runtime x86 features understood by Cranelift and
    /// the hosted C driver. Never enable a feature merely from the target
    /// triple; Rust's detection also checks OS support for extended state.
    pub fn features(self) -> Vec<(&'static str,&'static str)> {
        let mut features=Vec::new();
        #[cfg(target_arch="x86_64")]
        if self==Self::Native {
            macro_rules! feature {($rust:tt,$clif:literal,$c:literal)=>{if std::arch::is_x86_feature_detected!($rust){features.push(($clif,$c));}}}
            feature!("sse3","has_sse3","-msse3");
            feature!("ssse3","has_ssse3","-mssse3");
            feature!("sse4.1","has_sse41","-msse4.1");
            feature!("sse4.2","has_sse42","-msse4.2");
            feature!("cmpxchg16b","has_cmpxchg16b","-mcx16");
            feature!("avx","has_avx","-mavx");
            feature!("avx2","has_avx2","-mavx2");
            feature!("fma","has_fma","-mfma");
            feature!("popcnt","has_popcnt","-mpopcnt");
            feature!("bmi1","has_bmi1","-mbmi");
            feature!("bmi2","has_bmi2","-mbmi2");
            feature!("lzcnt","has_lzcnt","-mlzcnt");
        }
        features
    }
}

pub struct ForeignUnit {
    pub text: String,
    pub origin: Span,
}

pub struct ObjectCode {
    pub bytes: Vec<u8>,
    pub ir: Option<String>,
    pub lower_ms: f64,
    pub codegen_ms: f64,
    pub object_ms: f64,
    pub cache_hit: bool,
    pub codegen_workers: usize,
    pub function_cache_hits:usize,
    pub function_cache_misses:usize,
    pub function_cache_read_ms:f64,
    pub function_cache_publish_ms:f64,
}

pub struct NativeObject {
    pub foreign: NativeSource,
    pub code: ObjectCode,
    pub optimization_ms: f64,
    pub body_copy_workers: usize,
    pub object_cache_key_ms: f64,
    pub object_cache_lookup_ms: f64,
    pub object_cache_publish_ms: f64,
}

pub const MAX_UNITS: usize = 8;
const FUNCTIONS_PER_UNIT: usize = 2_000;

/// Lower the runtime closure of the verified package entry point.
pub fn emit(check: &Check) -> Result<NativeSource, Diagnostic> {
    let workers = thread::available_parallelism().map_or(1, usize::from);
    emit_with_limit(check, workers)
}

/// Lower the same runtime closure with a bounded number of translation units.
/// Each unit expects the driver to include the common generated header first.
pub fn emit_with_limit(check: &Check, max_units: usize) -> Result<NativeSource, Diagnostic> {
    emit_c(check, max_units, Optimizations::default())
}

pub fn emit_c(
    check: &Check,
    max_units: usize,
    optimizations: Optimizations,
) -> Result<NativeSource, Diagnostic> {
    emit_c_target(check, max_units, optimizations, false, None, None, false)
}

/// C translation units for the cross-linked freestanding x86-64 firmware target.
pub fn emit_firmware_c(
    check: &Check,
    optimizations: Optimizations,
) -> Result<NativeSource, Diagnostic> {
    emit_c_target(
        check,
        1,
        optimizations,
        false,
        Some(FirmwareTarget::X86_64Qemu),
        None,
        false,
    )
}

/// Emit native FFI definitions of a checked source package for a static archive.
pub fn emit_c_archive(
    check: &Check,
    optimizations: Optimizations,
) -> Result<NativeSource, Diagnostic> {
    // One generated C unit keeps private Hue symbols local to the archive member.
    emit_c_target(check, 1, optimizations, true, None, None, false)
}

/// Map the ordinary verified program entry onto the SDK's C startup symbol.
/// The native SDK must call this once, on its initialization thread.
pub fn emit_c_vendor_main(check: &Check, optimizations: Optimizations, symbol: &str) -> Result<NativeSource, Diagnostic> {
    validate_vendor_main_name(check, symbol)?;
    emit_c_target(check, 1, optimizations, false, None, Some(symbol), false)
}

/// External freestanding output is a pure Hue C closure; the explicitly
/// configured SDK startup calls the ordinary verified Hue entry exactly once.
/// This is separate from the built-in board recipe and hosted emitters.
pub fn emit_c_external_freestanding(check: &Check, optimizations: Optimizations, symbol: &str) -> Result<NativeSource, Diagnostic> {
    validate_vendor_main_name(check, symbol)?;
    emit_c_target(check, 1, optimizations, false, None, Some(symbol), true)
}

fn validate_vendor_main_name(check: &Check, symbol: &str) -> Result<(), Diagnostic> {
    let span = check.project.modules.first().map_or(Span::default(), |m| Span::new(m.file, 0, 0));
    Types { public_header: true, ..Types::default() }.interface_identifier(symbol, span)?;
    if symbol == "main" || symbol.starts_with("hue_") || symbol.starts_with('_') {
        return Err(unsupported(span, "vendor-main entry must be a non-reserved SDK symbol, distinct from main"));
    }
    if check.functions.iter().any(|f| (f.signature.ffi.is_some() || explicit_extern(&f.signature)) && ffi_link_name(&f.signature) == symbol) {
        return Err(unsupported(span, format!("vendor-main entry '{symbol}' conflicts with an existing native interface")));
    }
    Ok(())
}

/// Build a standalone C11 header from the checked exported interfaces, not
/// from the private C translation unit. The frontend has already lowered
/// CRepr adapters and resolved any explicit symbol names at this point.
pub fn c_library_header(check: &Check) -> Result<String, Diagnostic> {
    c_library_interface(check).map(|(header, _)| header)
}

/// Build the public bridge header for an executable or mixed C build.
///
/// This contains both Hue's native exports and the C declarations for native
/// imports declared by the checked Hue program.  Imports are declarations only
/// and carry no safety proof.  The generated ABI guards make a mismatched C or
/// C++ translation unit fail at compile time instead of silently selecting a
/// different calling convention or data model.
pub fn c_bridge_header(check: &Check) -> Result<String, Diagnostic> {
    c_bridge_header_for_entry(check, None)
}

pub fn c_bridge_header_for_entry(check: &Check, vendor_main: Option<&str>) -> Result<String, Diagnostic> {
    if let Some(error) = check.diagnostics.first() {
        return Err(error.clone());
    }
    let mut types = Types {
        public_header: true,
        ..Types::default()
    };
    let mut declarations = BTreeMap::new();
    for function in &check.functions {
        let signature = &function.signature;
        let export = ffi_export(signature)
            && check
                .project
                .is_entry_package(check.project.functions[function.id].module);
        let import = signature
            .foreign
            .is_some_and(|foreign| foreign.trust.is_some())
            && signature.ffi.is_some()
            && check
                .project
                .is_entry_package(check.project.functions[function.id].module)
            && !export;
        if signature.generated_thread_copy || !export && !import {
            continue;
        }
        if export && signature.ffi.as_ref().is_some_and(|interface| interface.trusted_caller)
            && signature.allocation == crate::syntax::AllocationEffect::MayAllocate
        {
            return Err(unsupported(signature.declaration,
                "A private trusted allocating executable export has no public C bridge header contract."));
        }
        let symbol = ffi_link_name(signature).to_owned();
        if declarations.insert(symbol.clone(), signature).is_some() {
            return Err(unsupported(
                signature.declaration,
                format!("duplicate bridge declaration '{symbol}'"),
            ));
        }
    }
    let mut prototypes = String::new();
    for (symbol, signature) in declarations {
        if signature
            .ffi
            .as_ref()
            .is_some_and(|interface| interface.trusted_caller)
        {
            return Err(unsupported(
                signature.declaration,
                "a bridge header cannot express trusted caller contracts; export a checked wrapper",
            ));
        }
        let head = types.c_head(signature, &symbol, true)?;
        writeln!(prototypes, "{head} HUE_NOEXCEPT;").unwrap();
    }
    if let Some(symbol) = vendor_main {
        validate_vendor_main_name(check, symbol)?;
        writeln!(prototypes, "/* SDK startup: call once during initialization. */\nint32_t {symbol}(void) HUE_NOEXCEPT;").unwrap();
    }
    let body = format!(
        "/* Generated by Hue. C/C++ bridge interface. */\n#pragma once\n#include <stdbool.h>\n#include <stddef.h>\n#include <stdint.h>\n\n{}{CXX_OPEN}{}{CXX_CLOSE}",
        types.declarations, prototypes
    );
    Ok(wrap_c_abi_header(check.project.c_abi, body))
}

/// Produce one interface for both C callers and the compiler. A native caller
/// must establish the documented preconditions; no runtime guard is inserted.
pub fn c_library_interface(
    check: &Check,
) -> Result<(String, Option<crate::huelib::contracts::Table>), Diagnostic> {
    let declarations = c_library_declarations(check)?;
    let span = check
        .functions
        .iter()
        .find(|f| {
            ffi_export(&f.signature)
                && check
                    .project
                    .is_entry_package(check.project.functions[f.id].module)
                && (!f.signature.requires.is_empty()
                    || !f.signature.ensures.is_empty()
                    || check.project.projected_contract_exports.contains(&f.id))
        })
        .map(|f| f.signature.declaration)
        .unwrap_or_default();
    let err = |reason| unsupported(span, reason);
    let table =
        crate::huelib::producer_contracts::export_table(check, &declarations).map_err(err)?;
    let header = if let Some(table) = &table {
        let annotated = table.annotate_header(&declarations).map_err(err)?;
        table.validate(&annotated).map_err(err)?;
        annotated
    } else {
        declarations
    };
    Ok((header, table))
}

// Archive consumers accept precisely this additional linkage envelope around
// scalar prototypes. Never preprocess arbitrary directives from a .huelib.
pub(crate) const CXX_OPEN: &str = "#if defined(__cplusplus)\nextern \"C\" {\n#endif\n";
pub(crate) const CXX_CLOSE: &str = "#if defined(__cplusplus)\n}\n#endif\n";
const PUBLIC_TYPES: &str = "#if defined(__cplusplus)\n#include <type_traits>\n#define HUE_STATIC_ASSERT static_assert\n#define HUE_ALIGNOF alignof\n#define HUE_ALIGNAS alignas\n#define HUE_NOEXCEPT noexcept\n#else\n#define HUE_STATIC_ASSERT _Static_assert\n#define HUE_ALIGNOF _Alignof\n#define HUE_ALIGNAS _Alignas\n#define HUE_NOEXCEPT\n#endif\n";
const PUBLIC_END: &str =
    "#undef HUE_STATIC_ASSERT\n#undef HUE_ALIGNOF\n#undef HUE_ALIGNAS\n#undef HUE_NOEXCEPT\n";

/// Add the platform ABI guard and C linkage around a generated public header.
///
/// The linkage specification is valid for both C11 and C++17.  C++ adapters
/// therefore include the exact declarations directly and only need an
/// explicit `extern "C"` shim for APIs that are not themselves C ABI.
fn wrap_c_abi_header(abi: CAbi, body: String) -> String {
    let long_size = abi.long_bytes();
    let digest = blake3::hash(format!("{}\n{body}", abi.name()).as_bytes()).to_hex();
    let guard = format!("HUE_PUBLIC_C_ABI_{}_H", digest[..16].to_ascii_uppercase());
    let mut header = format!(
        "/* Hue public C ABI. Do not hand-edit. */\n#ifndef {guard}\n#define {guard}\n#include <limits.h>\n"
    );
    header.push_str(PUBLIC_TYPES);
    header.push_str(match abi {
        CAbi::Aapcs64 => "#if !defined(__aarch64__) || defined(_WIN32) || defined(__APPLE__)\n#error Hue C interoperability requires an AArch64 AAPCS64 target\n#endif\n",
        CAbi::AppleArm64 => "#if !defined(__APPLE__) || !defined(__aarch64__) || defined(_WIN32)\n#error Hue C interoperability requires an Apple ARM64 target\n#endif\n",
        CAbi::Win64 => "#if (!defined(__x86_64__) && !defined(_M_X64)) || !defined(_WIN64)\n#error Hue C interoperability requires an x86-64 Win64 target\n#endif\n",
        CAbi::Sysv64 => "#if (!defined(__x86_64__) && !defined(_M_X64)) || defined(_WIN32)\n#error Hue C interoperability requires a System V x86-64 target\n#endif\n",
    });
    writeln!(
        header,
        "HUE_STATIC_ASSERT(CHAR_BIT == 8 && sizeof(char) == 1 && HUE_ALIGNOF(char) == 1 && sizeof(short) == 2 && HUE_ALIGNOF(short) == 2 && sizeof(int) == 4 && HUE_ALIGNOF(int) == 4 && sizeof(long) == {long_size} && sizeof(float) == 4 && HUE_ALIGNOF(float) == 4 && sizeof(double) == 8 && HUE_ALIGNOF(double) == 8 && sizeof(void *) == 8 && HUE_ALIGNOF(void *) == 8, \"Hue C ABI scalar layout\");"
    )
    .unwrap();
    header.push_str(
        "#if CHAR_MIN >= 0\n#error Hue C interoperability requires signed plain char\n#endif\n",
    );
    header.push_str(&body);
    header.push_str(PUBLIC_END);
    header.push_str(&format!("#endif /* {guard} */\n"));
    header
}

fn c_library_declarations(check: &Check) -> Result<String, Diagnostic> {
    if let Some(error) = check.diagnostics.first() {
        return Err(error.clone());
    }
    let mut exports = BTreeMap::new();
    for function in &check.functions {
        let signature = &function.signature;
        if ffi_export(signature)
            && check
                .project
                .is_entry_package(check.project.functions[function.id].module)
        {
            let symbol = ffi_link_name(signature);
            if exports.insert(symbol, signature).is_some() {
                return Err(unsupported(
                    signature.declaration,
                    format!("duplicate library export '{symbol}'"),
                ));
            }
        }
    }
    if exports.is_empty() {
        return Err(unsupported(
            Span::default(),
            "a native library must define at least one `ffi export fn`",
        ));
    }
    let mut types = Types {
        public_header: true,
        ..Types::default()
    };
    let mut prototypes = String::new();
    for (symbol, signature) in exports {
        if signature.ffi.as_ref().is_some_and(|ffi| ffi.trusted_caller) {
            return Err(unsupported(
                signature.declaration,
                "a generated library header cannot express trusted caller contracts; export a checked wrapper",
            ));
        }
        let head = types.c_head(signature, symbol, true)?;
        writeln!(prototypes, "{head};").unwrap();
    }
    let records = if types.declarations.is_empty() {
        String::new()
    } else {
        format!("{PUBLIC_TYPES}{}{PUBLIC_END}", types.declarations)
    };
    Ok(format!(
        "/* Generated by Hue. C11 public interface. */\n#pragma once\n#include <stdbool.h>\n#include <stddef.h>\n#include <stdint.h>\n\n{records}{CXX_OPEN}{prototypes}{CXX_CLOSE}"
    ))
}

// Firmware permits only this compiler-reviewed, stateless integer arithmetic
// provider. A replacement file in HUE_STD_PATH does not acquire this status;
// the checked Hue declarations must match the compiler's bundled source, and
// the linked C implementation comes from compiler bytes, never that path.
fn firmware_quad_module(check:&Check,module:usize)->bool {
    check.project.is_std_module(module)
        && check.project.qualified_module(module)=="std::num::quad"
        && check.sources.files[check.project.modules[module].file].text.as_str()
            == include_str!("../../../std/src/num/quad.hue")
}
fn firmware_quad_function(program:&plan::Program<'_>, function:&Function)->bool {
    explicit_extern(&function.signature)
        && !ffi_export(&function.signature)
        && firmware_quad_module(program.check,program.module(function.id))
        && matches!(ffi_link_name(&function.signature),
            "hue_quad_from_f64"|"hue_quad_to_f64"|"hue_quad_add"|"hue_quad_sub"|
            "hue_quad_mul"|"hue_quad_div"|"hue_quad_eq"|"hue_quad_lt")
}
fn firmware_foreign_allowed(program:&plan::Program<'_>)->bool {
    let check=program.check;
    if program.functions.iter().any(|f|
        (f.signature.foreign.is_some()||ffi_export(&f.signature)) && !firmware_quad_function(program,f))
    { return false; }
    let entry=program.entry.expect("firmware entry");
    if !check.summaries[entry].assumes_foreign_contracts {return true;}
    // Walk the verification call graph, not just optimized emitted calls:
    // an eliminated foreign call may still be required for a proof.
    let mut pending=vec![entry];
    let mut visited=BTreeSet::new();
    while let Some(id)=pending.pop() {
        if !visited.insert(id){continue;}
        let Some(report)=check.reports.get(id) else{return false;};
        if report.assumes_foreign_contracts {
            let module=check.project.functions[id].module;
            if !firmware_quad_module(check,module){return false;}
        }
        pending.extend(report.reached_calls.iter().map(|call|call.callee));
    }
    true
}
fn emit_c_target(
    check: &Check,
    max_units: usize,
    optimizations: Optimizations,
    archive: bool,
    firmware: Option<FirmwareTarget>,
    vendor_main: Option<&str>,
    external_freestanding: bool,
) -> Result<NativeSource, Diagnostic> {
    let start = Instant::now();
    let requested_slots = external_freestanding && check.project.external_target.as_ref()
        .is_some_and(|t|t.capabilities.contains("static_slots"));
    let slots = requested_slots && crate::session::heap_policy::bounded_static_slots(check);
    if requested_slots {
        let count = check.functions.len();
        if count != check.project.functions.len()
            || count != check.reports.len()
            || count != check.summaries.len()
            || check.functions.iter().enumerate().any(|(id,f)|f.id!=id)
            || check.project.slot_provider().is_some_and(|id|id>=count)
        {
            return Err(unsupported(Span::default(), "external static_slots requires complete typed function and verification reports"));
        }
        if check.project.external_target.as_ref().is_none_or(|t|!t.static_slots())
            || check.project.slot_provider().is_none()
        {
            return Err(unsupported(Span::default(), "external static_slots requires a pure target and root slot selector"));
        }
        if let Some(diagnostic)=crate::session::target_capabilities::check(check, None) {
            return Err(diagnostic);
        }
        // Repeat the reachability audit at the machine-code boundary, including
        // explicit forbid when the caller has cleared frontend diagnostics.
        if let Some(diagnostic)=crate::session::heap_policy::check(check, crate::resolve::PackageKind::Exe, None, slots) {
            return Err(diagnostic);
        }
    }
    let program = prepare_target(check, optimizations, archive, firmware, external_freestanding, 1)?;
    if firmware.is_some() && !firmware_foreign_allowed(&program) {
        return Err(unsupported(
            program.root,
            "firmware cannot depend on foreign code",
        ));
    }
    if program.firmware_string_layout_only() {
        validate_firmware_string_layout_only(&program)?;
    }
    let reviewed_provider = if external_freestanding { crate::session::provider_bridge::admit(check)? } else { None };
    if external_freestanding {
        if slots {
            // All executable bodies have resolved allocator modes now. No
            // ordinary heap/inherited fallback may enter the bounded image.
            if program.functions.iter().any(|f| f.blocks.iter().any(|b|
                !matches!(b.allocator, crate::ir::AllocatorMode::SlotProvider(_) | crate::ir::AllocatorMode::Refuse)))
            {
                return Err(unsupported(program.root, "external static_slots cannot use an ordinary heap allocator"));
            }
            for selector in &program.slot_providers {
                let Some(function)=check.functions.get(*selector) else {
                    return Err(unsupported(program.root, "invalid static slot selector"));
                };
                let Some(summary)=check.summaries.get(*selector) else {
                    return Err(unsupported(program.root, "missing static slot selector proof"));
                };
                if let Some(diagnostic)=verify_slot_selector(function, summary, function.signature.declaration) {
                    return Err(diagnostic);
                }
            }
        }
        let entry=program.entry.expect("external freestanding has one checked entry");
        if program.functions.iter().any(|f| (f.signature.foreign.is_some() || f.signature.ffi.is_some())
                && reviewed_provider.as_ref().is_none_or(|b|b.leaf!=f.id))
            || !program.inline.is_empty()
            || (reviewed_provider.is_none() && !check.summaries[entry].independently_verified())
            || program.math || (program.slot_layout().is_some() && !slots)
        {
            return Err(unsupported(program.root,
                "external freestanding requires an independently verified Hue closure without native SDK or math runtime dependencies; bounded slot allocation requires static_slots"));
        }
    }
    let optimization_ms = start.elapsed().as_secs_f64() * 1000.0;
    let (mut types, mut declarations, mut work) = prepare_c_units(&program)?;
    if !program.inline_trait_payloads.is_empty() {
        types.define_inline_trait(&program.inline_trait_payloads, program.root)?;
    }
    let mut definitions = String::new();
    let mut starts = Vec::new();
    for function in &program.functions {
        if explicit_extern(&function.signature) {
            continue;
        }
        starts.push(definitions.len());
        let mut body = Body {
            out: &mut definitions,
            types: &mut types,
            work: &mut work,
            trait_tables: &program.trait_tables,
            temporary: 0,
            allocator: crate::ir::AllocatorMode::Heap,
            slot_layout: program.slot_layout(),
            promoted_tables: BTreeSet::new(),
        };
        let simd = program
            .strict_simd_add(function)
            .map_err(|diagnostic| *diagnostic)?;
        let noalias = simd.is_some_and(|plan| program.strict_simd_noalias(function, plan));
        body.function(function, &mut declarations, simd, noalias, optimizations.storage_elision && !optimizations.instrument_trust)?;
    }
    // Each APE host gets a private translation unit; only its entry
    // wrapper crosses that boundary. Function IDs are local to each graph.
    let mut units = split_units(
        definitions,
        &starts,
        if check.project.ape { 1 } else { max_units },
    );
    emit_statics(&program, &mut types, &mut declarations, &mut units)?;
    emit_assets(&program, &mut declarations, &mut units);
    emit_trait_tables(&program, &mut types, &mut declarations, &mut units)?;
    if let Some(entry) = program.entry {
        if let Some(symbol) = vendor_main {
            if program.uses_process_arguments() {
                return Err(unsupported(program.root, "vendor-main has no process argc/argv; use the ordinary Hue entry or an explicit SDK adapter"));
            }
            let ret = if check.functions[entry].signature.ret == Type::Unit {
                format!("hue_f{entry}(); return 0;")
            } else { format!("return hue_f{entry}();") };
            writeln!(units[0], "int32_t {symbol}(void) {{ {ret} }}").unwrap();
        } else if program.uses_process_arguments() {
            writeln!(units[0], "extern void hue_process_args_init(int, char **);").unwrap();
            let ret = if check.functions[entry].signature.ret == Type::Unit {
                format!("hue_f{entry}(); return 0;")
            } else { format!("return hue_f{entry}();") };
            writeln!(units[0], "int main(int argc, char **argv) {{ hue_process_args_init(argc, argv); {ret} }}").unwrap();
        } else if check.functions[entry].signature.ret == Type::Unit {
            writeln!(
                units[0],
                "int main(void) {{ (void)hue_f{entry}(); return 0; }}"
            )
            .unwrap();
        } else {
            writeln!(units[0], "int main(void) {{ return hue_f{entry}(); }}").unwrap();
        }
    }
    let linkage = if archive || check.project.ape {
        "static "
    } else {
        ""
    };
    for (&id, (payload, span)) in &work.copy_callbacks {
        let ty = types.name(payload, *span)?;
        let head = format!("{linkage}uint64_t hue_copy_callback_{id}(const void *data)");
        writeln!(declarations, "{head};").unwrap();
        writeln!(units[0], "{head} {{ {ty} value; memcpy(&value, data, sizeof(value)); return hue_f{id}(&value); }}").unwrap();
    }
    for (&id, (parameters, span)) in &work.void_callbacks {
        let mut head = format!("{linkage}void hue_c_callback_{id}(");
        let mut arguments = String::new();
        if parameters.is_empty() {
            head.push_str("void");
        }
        for (index, ty) in parameters.iter().enumerate() {
            if index != 0 {
                head.push_str(", ");
                arguments.push_str(", ");
            }
            if let Some(data) = types.c_slice_data(ty, *span)? {
                let view = types.name(ty, *span)?;
                write!(head, "{data} v{index}_data, uint64_t v{index}_len").unwrap();
                write!(
                    arguments,
                    "({view}){{ .data = v{index}_data, .len = v{index}_len }}"
                )
                .unwrap();
            } else {
                write!(head, "{} v{index}", types.c_type(ty, *span)?).unwrap();
                write!(arguments, "v{index}").unwrap();
            }
        }
        head.push(')');
        writeln!(declarations, "{head};").unwrap();
        writeln!(units[0], "{head} {{ (void)hue_f{id}({arguments}); }}").unwrap();
    }
    if archive && starts.is_empty() {
        units.clear();
    }
    let mut source = finish_c_units(&program, types, declarations, work, true)?;
    if firmware.is_some() && (!source.c_sources.is_empty() || !source.links.is_empty()) {
        return Err(unsupported(
            program.root,
            "firmware cannot depend on foreign sources or native libraries",
        ));
    }
    source.units = units;
    source.reviewed_provider_object=reviewed_provider.map(|bridge|bridge.object);
    if let Some(symbol) = vendor_main { source.exports.push(symbol.to_owned()); source.exports.sort(); }
    source.optimization_ms = optimization_ms;
    Ok(source)
}

fn emit_assets(program: &plan::Program<'_>, declarations: &mut String, units: &mut [String]) {
    let local = units.len() == 1;
    let mut definitions = String::new();
    for (symbol, bytes) in &program.assets {
        let len = bytes.len().max(1);
        if !local { writeln!(declarations, "extern const uint8_t {symbol}[{len}];").unwrap(); }
        let linkage = if local { "static " } else { "" };
        write!(definitions, "{linkage}const uint8_t {symbol}[{len}] = \"").unwrap();
        if bytes.is_empty() { definitions.push_str("\\000"); }
        for byte in bytes.iter() { write!(definitions, "\\{byte:03o}").unwrap(); }
        definitions.push_str("\";\n");
    }
    units[0].insert_str(0, &definitions);
}

fn emit_statics(
    program: &plan::Program<'_>,
    types: &mut Types,
    declarations: &mut String,
    units: &mut [String],
) -> Result<(), Diagnostic> {
    let local = units.len() == 1;
    let mut definitions = String::new();
    for definition in program.statics.values() {
        let ty = types.name(&definition.ty, definition.span)?;
        let symbol = plan::static_symbol(definition.id);
        let qualifier = if definition.mutable { "" } else { "const " };
        let initial = match (&definition.initial, &definition.ty) {
            (ScalarStatic::Int(value), Type::Int(int)) => {
                if int.signed && *value == int.limits().0 {
                    format!("INT{}_MIN", int.bits)
                } else if *value < 0 {
                    format!("(-INT64_C({}))", value.unsigned_abs())
                } else {
                    format!("UINT64_C({value})")
                }
            }
            (ScalarStatic::Bool(value), Type::Bool) => value.to_string(),
            (ScalarStatic::Char(value), Type::Char) => format!("UINT32_C({})", *value as u32),
            _ => {
                return Err(unsupported(
                    definition.span,
                    "static initializer has no native scalar representation",
                ));
            }
        };
        if !local {
            writeln!(declarations, "extern {qualifier}{ty} {symbol};").unwrap();
        }
        let linkage = if local { "static " } else { "" };
        writeln!(
            definitions,
            "{linkage}{qualifier}{ty} {symbol} = ({ty})({initial});"
        )
        .unwrap();
    }
    units[0].insert_str(0, &definitions);
    Ok(())
}

fn emit_trait_tables(
    program: &plan::Program<'_>,
    types: &mut Types,
    declarations: &mut String,
    units: &mut [String],
) -> Result<(), Diagnostic> {
    if program.trait_tables.is_empty() {
        return Ok(());
    }
    types.trait_descriptor();
    let local = units.len() == 1;
    let mut defined = BTreeSet::new();
    let mut definitions = String::new();
    for (methods, (table, span)) in &program.trait_tables {
        for &id in methods {
            if !defined.insert(id) {
                continue;
            }
            let signature = &program.check.functions[id].signature;
            let ret = types.name(&signature.ret, *span)?;
            let receiver = types.name(&signature.params[0].ty, *span)?;
            write!(
                definitions,
                "static {ret} hue_trait_adapter_{id}(void *data"
            )
            .unwrap();
            for (index, param) in signature.params.iter().enumerate().skip(1) {
                let ty = types.name(&param.ty, *span)?;
                write!(definitions, ", {ty} arg{index}").unwrap();
            }
            write!(definitions, ") {{ return hue_f{id}(({receiver})data").unwrap();
            for index in 1..signature.params.len() {
                write!(definitions, ", arg{index}").unwrap();
            }
            writeln!(definitions, "); }}").unwrap();
        }
        let symbol = plan::trait_table_symbol(*table);
        if !local {
            writeln!(declarations, "extern const hue_trait_slot {symbol}[];").unwrap();
        }
        let linkage = if local { "static " } else { "" };
        write!(definitions, "{linkage}const hue_trait_slot {symbol}[] = {{").unwrap();
        if methods.is_empty() {
            definitions.push_str("NULL");
        }
        for &id in methods {
            write!(definitions, "(hue_trait_slot)hue_trait_adapter_{id},").unwrap();
        }
        writeln!(definitions, "}};").unwrap();
    }
    units[0].insert_str(0, &definitions);
    Ok(())
}

pub fn emit_cranelift(
    check: &Check,
    release: bool,
    dump_ir: bool,
) -> Result<NativeObject, Diagnostic> {
    emit_cranelift_with_options(check, release, dump_ir, Optimizations::default())
}

pub fn emit_cranelift_with_options(
    check: &Check,
    release: bool,
    dump_ir: bool,
    optimizations: Optimizations,
) -> Result<NativeObject, Diagnostic> {
    emit_cranelift_target(check, release, dump_ir, optimizations, false, None, 1)
}

/// Emit native FFI definitions of a checked source package for a static archive.
pub fn emit_cranelift_archive(
    check: &Check,
    release: bool,
    optimizations: Optimizations,
) -> Result<NativeObject, Diagnostic> {
    emit_cranelift_target(check, release, false, optimizations, true, None, 1)
}

/// Build with an optional trusted host-local object cache.
pub fn emit_cranelift_cached(
    check: &Check,
    release: bool,
    optimizations: Optimizations,
    archive: bool,
    cache: &Path,
) -> Result<NativeObject, Diagnostic> {
    emit_cranelift_target(check, release, false, optimizations, archive, Some(cache), 1)
}

/// Native build entry point with an explicit worker budget. Diagnostic IR
/// and library API wrappers retain their deterministic single-worker path.
pub fn emit_cranelift_build(
    check: &Check,
    release: bool,
    optimizations: Optimizations,
    archive: bool,
    cache: Option<&Path>,
    jobs: usize,
) -> Result<NativeObject, Diagnostic> {
    emit_cranelift_target(check, release, false, optimizations, archive, cache, jobs)
}

fn emit_cranelift_target(
    check: &Check,
    release: bool,
    dump_ir: bool,
    optimizations: Optimizations,
    archive: bool,
    cache: Option<&Path>,
    jobs: usize,
) -> Result<NativeObject, Diagnostic> {
    let start = Instant::now();
    if check.project.ape {
        return Err(unsupported(
            Span::default(),
            "target 'ape' requires the C backend",
        ));
    }
    if check.project.external_target.is_some() {
        return Err(unsupported(
            Span::default(),
            "external toolchain targets require the C backend",
        ));
    }
    let program = prepare_target(check, optimizations, archive, None, false, jobs)?;
    let optimization_ms = start.elapsed().as_secs_f64() * 1000.0;
    let (types, declarations, work) = prepare_c_units(&program)?;
    let foreign = finish_c_units(&program, types, declarations, work, false)?;
    let store = cache
        .filter(|_| !dump_ir)
        .and_then(|root| object_cache::Store::open(root).ok());
    let key_start = Instant::now();
    let key = store
        .as_ref()
        .map(|_| object_cache::key(&program, release, optimizations, archive, jobs));
    let object_cache_key_ms=if store.is_some(){key_start.elapsed().as_secs_f64()*1000.0}else{0.0};
    let lookup_start=Instant::now();
    let cached = store
        .as_ref()
        .zip(key.as_ref())
        .and_then(|(store, key)| store.restore(key));
    let object_cache_lookup_ms=if store.is_some(){lookup_start.elapsed().as_secs_f64()*1000.0}else{0.0};
    let mut object_cache_publish_ms=0.0;
    let code=if let Some(code)=cached{code}else{
        let code = cranelift::emit(&program, release, dump_ir, optimizations.target_cpu, optimizations.storage_elision, jobs, cache.filter(|_|store.is_some()))?;
        if let Some((store, key)) = store.as_ref().zip(key.as_ref()) {
            let publish_start=Instant::now();
            let _ = store.store(key, &code.bytes);
            object_cache_publish_ms=publish_start.elapsed().as_secs_f64()*1000.0;
        }
        code
    };
    Ok(NativeObject {
        foreign,
        code,
        optimization_ms,
        body_copy_workers: program.body_copy_workers,
        object_cache_key_ms,object_cache_lookup_ms,object_cache_publish_ms,
    })
}

/// Runtime-only Hue CFGs after applying the same native verification gate.
pub fn optimized_ir(check: &Check) -> Result<Vec<std::sync::Arc<Function>>, Diagnostic> {
    optimized_ir_with_options(check, Optimizations::default())
}

pub fn optimized_ir_with_options(
    check: &Check,
    optimizations: Optimizations,
) -> Result<Vec<std::sync::Arc<Function>>, Diagnostic> {
    Ok(prepare(check, optimizations, false)?.functions)
}

fn prepare(
    check: &Check,
    optimizations: Optimizations,
    archive: bool,
) -> Result<plan::Program<'_>, Diagnostic> {
    prepare_target(check, optimizations, archive, None, false, 1)
}

fn prepare_target(
    check: &Check,
    optimizations: Optimizations,
    archive: bool,
    firmware: Option<FirmwareTarget>,
    external_freestanding: bool,
    jobs: usize,
) -> Result<plan::Program<'_>, Diagnostic> {
    if let Some(error) = check.diagnostics.first() {
        return Err(error.clone());
    }
    let root = check
        .project
        .modules
        .first()
        .map_or(Span::default(), |module| Span::new(module.file, 0, 0));
    // A Check may have stopped before verification (for example, after
    // rejecting an inline native queue effect). Clearing diagnostics cannot
    // manufacture the typed functions and per-function proof tables required
    // by either native backend, including archives and vendor entry points.
    let count=check.functions.len();
    if count!=check.project.functions.len() || count!=check.reports.len() || count!=check.summaries.len()
        || check.functions.iter().enumerate().any(|(id,f)|f.id!=id)
        || check.project.slot_provider().is_some_and(|id|id>=count)
    {
        return Err(unsupported(root,"native emission requires complete typed function and verification reports"));
    }
    if external_freestanding && (archive || firmware.is_some() || check.project.ape
        || check.project.external_target.as_ref().is_none_or(|target|
            target.environment!=TargetKind::Freestanding || target.capabilities.contains("heap")
                || !matches!(target.abi,CAbi::Sysv64|CAbi::Aapcs64)))
    {
        return Err(unsupported(root,"check for an explicit allocation-free external freestanding ELF target before native emission"));
    }
    let expected = if firmware.is_some() || external_freestanding {
        TargetKind::Freestanding
    } else {
        TargetKind::Hosted
    };
    if check.project.target != expected {
        return Err(unsupported(
            root,
            if firmware.is_some() || external_freestanding {
                "firmware requires the freestanding build environment"
            } else {
                "native output requires a hosted target; use --firmware x86_64-qemu for the freestanding C backend"
            },
        ));
    }
    if check.project.firmware != firmware {
        let message = match firmware {
            Some(target) => format!(
                "check this program for the {} target before firmware emission",
                target.name()
            ),
            None => "a firmware-checked program cannot be emitted by the hosted backend".into(),
        };
        return Err(unsupported(root, message));
    }
    if archive {
        if check.project.ape {
            return Err(unsupported(root, "target 'ape' requires an executable"));
        }
        if check.project.slot_provider().is_some() {
            return Err(unsupported(
                root,
                "a custom slot provider belongs to one executable",
            ));
        }
        return plan::prepare(check, root, None, optimizations, jobs);
    }
    let entry = check
        .project
        .functions
        .iter()
        .position(|entry| check.project.is_runtime_entry(entry))
        .ok_or_else(|| {
            Diagnostic::error(
                "HUE-N001",
                if check.project.library_entry() {
                    "`lib.hue` is a source library; add `main.hue` to build an executable"
                } else {
                    "Missing `main` function in the entry file"
                },
                root,
            )
        })?;
    let main = &check.functions[entry].signature;
    if !main.params.is_empty()
        || !matches!(main.ret, Type::Unit | Type::I32)
        || !main.requires.is_empty()
        || check
            .inferred_requirements
            .get(entry)
            .is_some_and(Option::is_some)
    {
        return Err(Diagnostic::error(
            "HUE-N001",
            "The entry function must take no arguments, have no caller requirements, and return () or i32",
            main.declaration,
        ));
    }

    plan::prepare(check, root, Some(entry), optimizations, jobs)
}

// Keep the frontend capability gate aligned with the backend's executable
// operands. This is a conservative graph, before branch proof and codegen
// optimizations: only literal conditions can drop a branch, and function
// references and trait witnesses are also edges.
pub(crate) fn capability_operands(
    function: &Function,
    mut visit: impl FnMut(&Expr),
    mut provider: impl FnMut(usize),
) {
    if function.blocks.is_empty() {
        return;
    }
    let reachable = plan::reach(&function.blocks);
    for (block, live) in function.blocks.iter().zip(reachable) {
        if !live {
            continue;
        }
        if let crate::ir::AllocatorMode::SlotProvider(id) = block.allocator {
            provider(id);
        }
        let mut block = block.clone();
        plan::visit_block_roots(&mut block, &mut |root| {
            plan::walk_mut(root, &mut |expr| {
                visit(expr);
                Ok::<(), std::convert::Infallible>(())
            })
        })
        .unwrap();
    }
}

pub(crate) fn provider_dependencies(function:&Function)->Vec<usize> {
    // A declaration-level ownership dependency is required even when the
    // function has an empty body or no executable call to its closer.
    let mut selectors=function.signature.unavailable_effect_closers.clone();
    if function.blocks.is_empty(){return selectors;}
    let live=plan::reach(&function.blocks);
    let mut f=function.clone();
    for (b,live) in f.blocks.iter_mut().zip(live) {
        if !live {
            b.instructions.clear();
            b.end=crate::ir::Terminator::Unreachable;
        } else if let crate::ir::AllocatorMode::SlotProvider(id)=b.allocator {
            selectors.push(id);
        }
    }
    // Includes proof-only instructions, trait witnesses and references,
    // unlike the native executable operand walk.
    f.summarize();
    selectors.extend(f.callees);
    selectors.sort_unstable();selectors.dedup();
    selectors
}

/// A type layout is not an allocation capability. This narrowly admits a
/// compiler-generated C representation only when every emitted body and the
/// proof dependencies it used independently exclude heap and foreign effects.
/// Do not assume a particular enum tag, even for known std type names.
fn validate_firmware_string_layout_only(program: &plan::Program<'_>) -> Result<(), Diagnostic> {
    let check=program.check;
    let error=||unsupported(program.root,
        "firmware layout-only String storage requires an independently verified heap-free and foreign-free closure");
    if !program.inline.is_empty() || !program.slot_providers.is_empty()
        || program.functions.iter().any(|f| f.signature.foreign.is_some() || f.signature.ffi.is_some())
    {
        return Err(error());
    }
    // Include erased proof operands via reached calls, and specialized native
    // bodies via their original verified IDs. Fail closed on missing indices.
    let mut pending=program.functions.iter().map(|f| program.origin(f.id)).collect::<Vec<_>>();
    let mut visited=BTreeSet::new();
    while let Some(id)=pending.pop() {
        if !visited.insert(id) {continue;}
        let (Some(function),Some(report),Some(summary))=(
            check.functions.get(id),check.reports.get(id),check.summaries.get(id))
        else {return Err(error());};
        if !summary.independently_verified()
            || function.signature.foreign.is_some() || function.signature.ffi.is_some()
            || summary.effects.may_allocate || summary.effects.may_resize || summary.effects.may_deallocate
            || report.allocation_origin.is_some() || report.reached_allocating_call
            || report.reached_resize || report.reached_deallocation
            || !report.diagnostics.is_empty() || !report.unchecked_bounds.is_empty()
            || !report.local_trust.is_empty() || !report.trusted_c.is_empty()
            || report.assumes_foreign_contracts || !report.allocation_assumptions.is_empty()
        {
            return Err(error());
        }
        pending.extend(report.reached_calls.iter().map(|call|call.callee));
    }
    // Repeat the existing strict no-heap policy at this new machine-code
    // admission, even if a caller removed frontend diagnostics.
    if let Some(diagnostic)=crate::session::heap_policy::check(
        check,crate::resolve::PackageKind::Exe,None,false)
    {
        return Err(diagnostic);
    }
    Ok(())
}

fn prepare_c_units(program: &plan::Program<'_>) -> Result<(Types, String, Work), Diagnostic> {
    let mut types = Types {
        ape: program.check.project.ape,
        ..Types::default()
    };
    let mut declarations = String::new();
    let mut work = Work {
        trust_checks: program.trust_checks.clone(),
        instrument_trust: program.instrument_trust,
        archive: program.entry.is_none() || program.check.project.ape,
        freestanding: program.check.project.target==TargetKind::Freestanding,
        firmware_string_layout_only: program.firmware_string_layout_only(),
        virtual_stack: virtual_stack_host(program),
        ..Work::default()
    };
    for function in &program.functions {
        let signature = &function.signature;
        if explicit_extern(signature) {
            let symbol = ffi_link_name(signature);
            work.externs.insert(function.id, symbol.to_owned());
            if signature.generated_thread_copy {
                writeln!(declarations, "extern uint8_t {symbol}(uint64_t, uint64_t (*)(const void *), const void *, uint64_t);").unwrap();
            } else {
                let head = types.c_head(signature, symbol, false)?;
                writeln!(declarations, "extern {head};").unwrap();
            }
            let module_id=program.check.project.thread_copy_adapter().filter(|_|signature.generated_thread_copy)
                .map_or(program.module(function.id),|(_,module,_)|module);
            let module = work.foreign.entry(module_id).or_default();
            module.origin.get_or_insert(signature.declaration);
        } else if signature.ffi.is_some() {
            let symbol = function_symbol(function);
            let head = types.c_head(signature, &symbol, false)?;
            let linkage = work.function_linkage(signature);
            writeln!(declarations, "{linkage}{head};").unwrap();
            work.ffi_definitions
                .insert(function.id, symbol.into_owned());
        }
    }
    for inline in &program.inline {
        register_inline(&mut types, &mut work, inline)?;
    }
    Ok((types, declarations, work))
}

fn finish_c_units(
    program: &plan::Program<'_>,
    mut types: Types,
    declarations: String,
    mut work: Work,
    emitting_hue_c: bool,
) -> Result<NativeSource, Diagnostic> {
    let check = program.check;
    let mut c_sources = BTreeMap::new();
    let mut ape_std_sources = BTreeSet::new();
    for (module, c) in &check.project.c_modules {
        let std_module = check.project.is_std_module(*module);
        if (std_module || check.project.ape || check.project.lazy_provider_native_module(*module)) && !work.foreign.contains_key(module) {
            continue;
        }
        if check.project.firmware.is_some() && firmware_quad_module(check,*module) {
            continue;
        }
        for (path, &span) in c.sources.iter().map(|(p, s)| (p, s)) {
            c_sources.entry(path.clone()).or_insert(span);
            if check.project.ape && std_module {
                ape_std_sources.insert(path.clone());
            }
        }
        if !c.blocks.is_empty() || !c.headers.is_empty() {
            work.foreign.entry(*module).or_default();
        }
    }
    for binding in &check.project.c_bindings {
        if binding.kind == "record"
            && (!(check.project.is_std_module(binding.module) || check.project.lazy_provider_native_module(binding.module))
                || work.foreign.contains_key(&binding.module))
        {
            work.foreign
                .entry(binding.module)
                .or_default()
                .extern_tags
                .insert(binding.name.clone());
        }
    }
    let mut links: BTreeMap<_, _> = check
        .project
        .links
        .iter()
        .map(|(name, &(kind, span))| (name.clone(), (kind, span, None)))
        .collect();
    let mut exports = BTreeSet::new();
    let mut uses_ffi = false;
    for function in &program.functions {
        let signature = &function.signature;
        let Some(interface) = &signature.ffi else {
            continue;
        };
        uses_ffi = true;
        if interface.export {
            exports.insert(interface.symbol.clone());
        }
        if let Some(library) = &interface.library {
            let dll_name = library
                .source
                .to_ascii_lowercase()
                .ends_with(".dll")
                .then(|| library.source.clone());
            match links.entry(library.link_name.clone()) {
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert((library.kind, signature.declaration, dll_name));
                }
                std::collections::btree_map::Entry::Occupied(entry)
                    if entry.get().0 != library.kind =>
                {
                    let mut error = unsupported(
                        signature.declaration,
                        format!("conflicting link kinds for '{}'", library.link_name),
                    );
                    error.related.push(crate::diag::Related {
                        span: entry.get().1,
                        message: "Other link selection".into(),
                    });
                    return Err(error);
                }
                std::collections::btree_map::Entry::Occupied(mut entry) => {
                    if entry.get().2.is_none() {
                        entry.get_mut().2 = dll_name;
                    }
                }
            }
        }
    }
    if cfg!(target_os = "linux")
        && program.math
        && check.project.target == TargetKind::Hosted
        && check.project.external_target.is_none()
        && !check.project.ape
    {
        links
            .entry("m".into())
            .or_insert((LinkKind::Dynamic, program.root, None));
    }
    // Winsock is a native provider dependency, not a global runtime
    // dependency. A pure Hue program (or unused std::net import) has no link.
    if check.project.source_os == crate::target::SourceOs::Windows
        && work.foreign.keys().any(|&module| {
            check.project.is_std_module(module)
                && check.project.qualified_module(module) == "std::net"
        })
    {
        links.entry("ws2_32".into()).or_insert((
            LinkKind::Dynamic,
            program.root,
            Some("ws2_32.dll".into()),
        ));
    }
    if check.project.source_os == crate::target::SourceOs::Windows
        && work.foreign.keys().any(|&module| check.project.is_std_module(module)
            && check.project.qualified_module(module) == "std::process::arguments")
    {
        links.entry("shell32".into()).or_insert((LinkKind::Dynamic, program.root, Some("shell32.dll".into())));
    }
    // Link reviewed platform crypto providers only when their module is reached.
    let crypto_random = work.foreign.keys().any(|&module| check.project.is_std_module(module)
        && check.project.qualified_module(module) == "std::crypto::random");
    let crypto_hash = work.foreign.keys().any(|&module| check.project.is_std_module(module)
        && check.project.qualified_module(module) == "std::crypto::hash");
    let crypto_aead = work.foreign.keys().any(|&module| check.project.is_std_module(module)
        && check.project.qualified_module(module) == "std::crypto::aead");
    match check.project.source_os {
        crate::target::SourceOs::Windows if crypto_random || crypto_hash || crypto_aead => {
            links.entry("bcrypt".into()).or_insert((LinkKind::Dynamic, program.root, Some("bcrypt.dll".into())));
        }
        crate::target::SourceOs::Linux if crypto_hash || crypto_aead => {
            links.entry("crypto".into()).or_insert((LinkKind::Dynamic, program.root, None));
        }
        crate::target::SourceOs::Macos if crypto_random => {
            links.entry("Security.framework".into()).or_insert((LinkKind::Dynamic, program.root, None));
        }
        _ => {}
    }
    // X11 is selected only for a reached Linux window provider, so games
    // that never create windows retain their former link closure.
    if check.project.source_os == crate::target::SourceOs::Linux
        && work.foreign.keys().any(|&module| {
            check.project.is_std_module(module)
                && check.project.qualified_module(module) == "std::window"
        })
    {
        links.entry("X11".into()).or_insert((LinkKind::Dynamic, program.root, None));
    }
    if check.project.source_os == crate::target::SourceOs::Macos
        && work.foreign.keys().any(|&module| {
            check.project.is_std_module(module)
                && check.project.qualified_module(module) == "std::window"
        })
    {
        links.entry("Cocoa.framework".into()).or_insert((LinkKind::Dynamic, program.root, None));
    }
    // A reached hosted GPU-map provider needs its real native loader/provider
    // library. Infer exactly the same dynamic selection a caller could declare
    // with #link, without requiring a global directive or linking unused
    // modules. Standard-module identity guards against user package spoofing.
    // Explicit project selections (including a static SDK) retain precedence;
    // sharing the renderer's foreign C adapter cannot create duplicate links.
    // External targets keep their independently configured toolchain/linkage.
    if check.project.target == TargetKind::Hosted
        && check.project.external_target.is_none()
        && !check.project.ape
    {
        let reached_gpu = |name: &str| work.foreign.keys().any(|&module| {
            check.project.is_std_module(module)
                && check.project.qualified_module(module) == name
        });
        use crate::target::SourceOs;
        match check.project.source_os {
            SourceOs::Windows if reached_gpu("std::gpu::vulkan") => {
                links.entry("vulkan-1".into()).or_insert((LinkKind::Dynamic, program.root, None));
            }
            SourceOs::Linux if reached_gpu("std::gpu::vulkan") => {
                links.entry("vulkan".into()).or_insert((LinkKind::Dynamic, program.root, None));
            }
            _ => {}
        }
        if check.project.source_os == SourceOs::Windows && reached_gpu("std::gpu::d3d12") {
            links.entry("hue_d3d12".into()).or_insert((LinkKind::Dynamic, program.root, None));
        }
    }
    if check.project.source_os == crate::target::SourceOs::Macos
        && work.foreign.keys().any(|&module| check.project.is_std_module(module)
            && matches!(check.project.qualified_module(module).as_str(), "std::render::metal" | "std::gpu::metal"))
    {
        for framework in ["Cocoa.framework","Metal.framework","QuartzCore.framework"] {
            links.entry(framework.into()).or_insert((LinkKind::Dynamic, program.root, None));
        }
    }
    if check.project.source_os == crate::target::SourceOs::Macos
        && work.foreign.keys().any(|&module| check.project.is_std_module(module)
            && check.project.qualified_module(module) == "std::gpu::resident")
    {
        for framework in ["Foundation.framework","Metal.framework"] {
            links.entry(framework.into()).or_insert((LinkKind::Dynamic, program.root, None));
        }
    }
    if check.project.source_os == crate::target::SourceOs::Macos
        && work.foreign.keys().any(|&module| check.project.is_std_module(module)
            && check.project.qualified_module(module) == "std::render::font")
    {
        for framework in ["CoreText.framework", "CoreGraphics.framework", "CoreFoundation.framework"] {
            links.entry(framework.into()).or_insert((LinkKind::Dynamic, program.root, None));
        }
    }
    let links: Vec<_> = links
        .into_iter()
        .map(|(name, (kind, span, dll_name))| NativeLibrary {
            name,
            kind,
            span,
            dll_name,
        })
        .collect();
    let virtual_stack = uses_virtual_stack(program);
    let uses_native_abi = virtual_stack || program.maps
        || program.strings
        || uses_ffi
        || !work.foreign.is_empty()
        || !c_sources.is_empty()
        || !links.is_empty();
    let native_abi = if let Some(target) = &check.project.external_target {
        target.abi
    } else if check.project.ape {
        CAbi::Sysv64
    } else {
        check
            .project
            .firmware
            .map_or_else(CAbi::default, |target| target.c_abi())
    };
    let check_native_abi = check.project.external_target.is_some()
        || uses_native_abi
        || check.project.firmware.is_some()
        || check.project.ape;
    if check_native_abi && check.project.c_abi != native_abi {
        return Err(unsupported(
            program.root,
            format!(
                "this native toolchain requires the {} C ABI",
                native_abi.name()
            ),
        ));
    }

    let mut slot_members = String::new();
    let mut slot_cases = String::new();
    for (index, (payload, span)) in program.slot_payloads.iter().enumerate() {
        let name = types.name(payload, *span)?;
        writeln!(slot_members, "    {name} payload{index};").unwrap();
        writeln!(slot_cases, "    case {index}: return bytes == sizeof({name}) && alignment == _Alignof({name}) ? &slot->payload{index} : NULL;").unwrap();
    }
    for (index, (item, count, span)) in program.slot_arrays.iter().enumerate() {
        let name = types.name(item, *span)?;
        let kind = program.slot_payloads.len() + index;
        writeln!(slot_members, "    {name} array{index}[{count}];").unwrap();
        writeln!(slot_cases, "    case {kind}: return bytes <= sizeof(slot->array{index}) && alignment == _Alignof({name}) && bytes % sizeof({name}) == 0 ? slot->array{index} : NULL;").unwrap();
    }
    if program.maps && program.slot_layout().is_some() {
        // The slot adapter returns pointers to the active typed member. Each
        // map allocation fits a single fixed slot, including key fragments.
        for (tag, ty) in [("DIRECTORY", "directory"), ("NODE", "node"), ("KEY", "key")] {
            writeln!(slot_members, "    hue_hash_{ty} hash_{ty};").unwrap();
            writeln!(slot_cases, "    case HUE_HASH_{tag}: return bytes == sizeof(hue_hash_{ty}) && alignment == _Alignof(hue_hash_{ty}) ? &slot->hash_{ty} : NULL;").unwrap();
        }
    }
    let mut header = if virtual_stack || emitting_hue_c
        || program.strings
        || program.maps
        || !types.declarations.is_empty()
        || !declarations.is_empty()
        || !work.foreign.is_empty()
    {
        let external_freestanding=check.project.external_target.as_ref().is_some_and(|t|t.environment==TargetKind::Freestanding);
        let memory = if external_freestanding {
            "void *memcpy(void *, const void *, size_t);\nvoid *memmove(void *, const void *, size_t);\nvoid *memset(void *, int, size_t);\nint memcmp(const void *, const void *, size_t);"
        } else { "#include <string.h>" };
        let runtime = if work.freestanding {
            "_Noreturn void abort(void);"
        } else {
            "#include <stdlib.h>"
        };
        format!(
            "#include <limits.h>\n#include <stdbool.h>\n#include <stddef.h>\n#include <stdint.h>\n\
         {runtime}\n{memory}\n\n\
         _Static_assert(INT_MAX == INT32_MAX && INT_MIN == INT32_MIN, \"Hue requires 32-bit C int\");\n\
         _Static_assert(SIZE_MAX == UINT64_MAX && sizeof(void *) == 8, \"Hue requires a 64-bit host\");\n\n",
        )
    } else {
        String::new()
    };
    if check_native_abi {
        // Apple ARM64 and Linux AAPCS64 use distinct platform ABIs. The
        // C compiler performs register classification; Hue still checks LP64
        // scalar/record layout and refuses mismatched target identities.
        if native_abi == CAbi::AppleArm64 {
            header.push_str("#if !defined(__APPLE__) || !defined(__aarch64__) || defined(_WIN32)\n#error Hue C interoperability requires an Apple ARM64 target\n#endif\n");
        } else if native_abi == CAbi::Aapcs64 {
            header.push_str("#if !defined(__aarch64__) || defined(_WIN32) || defined(__APPLE__)\n#error Hue C interoperability requires an AArch64 AAPCS64 target\n#endif\n");
        } else {
            header.push_str("#if !defined(__x86_64__) && !defined(_M_X64)\n#error Hue C interoperability requires an x86-64 C target\n#endif\n");
        }
        header.push_str(match native_abi {
            CAbi::Win64 => "#if !defined(_WIN64)\n#error Hue C interoperability requires a Win64 target\n#endif\n",
            CAbi::Sysv64 => "#if defined(_WIN32)\n#error Hue C interoperability requires a System V x86-64 target\n#endif\n",
            CAbi::Aapcs64 => "#if defined(_WIN32) || defined(__APPLE__)\n#error Hue C interoperability requires AAPCS64 rather than Windows or Apple ARM64\n#endif\n",
            CAbi::AppleArm64 => "#if !defined(__APPLE__) || defined(_WIN32)\n#error Hue C interoperability requires Apple ARM64\n#endif\n",
        });
        let long_size = native_abi.long_bytes();
        writeln!(header, "_Static_assert(CHAR_BIT == 8 && sizeof(long) == {long_size} && sizeof(float) == 4 && sizeof(double) == 8, \"Hue C ABI scalar layout\");").unwrap();
    }
    if check.project.ape {
        header.push_str(
            "_Static_assert(sizeof(size_t) == 8 && _Alignof(size_t) == 8 && _Alignof(void *) == 8 && _Alignof(long) == 8 && _Alignof(int) == 4 && sizeof(bool) == 1, \"Hue APE LP64 alignment\");\n",
        );
    }
    header.reserve(types.declarations.len() + declarations.len());
    if program.maps {
        if program.slot_layout().is_some() {
            header.push_str("#define HUE_HASH_SLOTS 1\n");
        }
        header.push_str(include_str!("native/hash_map.h"));
        header.push('\n');
    }
    if program.strings {
        header.push_str("typedef struct { uint8_t *data; uint64_t len, cap; } hue_owned_string;\n");
        if !program.firmware_string_layout_only() {
            header.push_str("extern uint8_t hue_string_extend(hue_owned_string *, const uint8_t *, uint64_t, uint64_t, uint64_t, uint64_t, uint64_t);\n");
        }
    }
    if virtual_stack {
        header.push_str(include_str!("native/data_stack_region.h"));
        header.push('\n');
    }
    header.push_str(&types.declarations);
    header.push_str(&declarations);
    let mut foreign_units = foreign_units(check, work.foreign)?;
    // First external freestanding slice is pure Hue. Preserve the
    // QEMU-specific reviewed foreign exception below, but do not grant it
    // or any SDK authority to a named profile merely because of its name.
    if check.project.external_target.as_ref().is_some_and(|t|t.environment==TargetKind::Freestanding)
        && (!foreign_units.is_empty() || !c_sources.is_empty() || !links.is_empty()
            || program.maps || program.strings || virtual_stack)
    {
        return Err(unsupported(program.root,
            "external freestanding currently supports pure Hue without linked SDK code or allocating container/runtime providers"));
    }
    // Check user-provided C before adding compiler helpers. Only the fixed
    // slot variants of the container helpers are freestanding.
    if check.project.firmware.is_some() {
        if !foreign_units.is_empty() {
            return Err(unsupported(
                program.root,
                "firmware cannot depend on foreign sources or native libraries",
            ));
        }
        if (program.maps || (program.strings && !program.firmware_string_layout_only()))
            && program.slot_layout().is_none()
        {
            return Err(unsupported(
                program.root,
                "firmware container storage requires a fixed slot provider",
            ));
        }
    }
    if check.project.firmware.is_some()
        && program.functions.iter().any(|f| firmware_quad_function(program,f))
    {
        foreign_units.push(ForeignUnit{
            text:include_str!(concat!(env!("OUT_DIR"),"/hue_quad_firmware.c")).into(),
            origin:program.root,
        });
    }
    if virtual_stack {
        let text = include_str!("native/data_stack_region.c")
            .replace("#include \"data_stack_region.h\"", "#include \"program.h\"");
        foreign_units.push(ForeignUnit { text, origin: program.root });
    }
    if program.maps {
        foreign_units.push(ForeignUnit {
            text: format!(
                "#include \"program.h\"\n{}",
                include_str!("native/hash_map.c")
            ),
            origin: program.root,
        });
    }
    if program.strings && !program.firmware_string_layout_only() {
        let mut text = String::from("#include \"program.h\"\n");
        if !types.has_utf8 {
            utf8::emit_c(&mut text);
        }
        if program.slot_layout().is_some() {
            writeln!(
                text,
                "#define HUE_STRING_SLOTS {}",
                crate::ir::CUSTOM_SLOT_BYTES
            )
            .unwrap();
        }
        text.push_str(include_str!("native/owned_string.c"));
        foreign_units.push(ForeignUnit {
            text,
            origin: program.root,
        });
    }
    if let Some(&selector) = program.slot_providers.first() {
        header.push_str("extern void *hue_c_slot_reserve(uint64_t, uint64_t, const void *, uint64_t, uint64_t);\nextern void *hue_c_slot_alloc(uint64_t, uint64_t, uint64_t, uint64_t);\nextern void hue_c_slot_release(void *);\nextern void *hue_c_slot_resize(uint64_t, uint64_t, void *, uint64_t, uint64_t, uint64_t);\n");
        foreign_units.push(ForeignUnit {
            text: slot_provider_source(
                &program.slot_providers,
                &slot_members,
                &slot_cases,
                !program.slot_arrays.is_empty(),
                check.project.external_target.as_ref().is_some_and(|t|t.static_slots()),
            ),
            origin: check.functions[selector].signature.declaration,
        });
    }
    Ok(NativeSource {
        header,
        units: Vec::new(),
        foreign_units,
        reviewed_provider_object:None,
        c_sources: c_sources.into_iter().collect(),
        ape_std_sources,
        links,
        exports: exports.into_iter().collect(),
        functions: program.functions.len(),
        optimization_ms: 0.0,
        promoted_storage: program.promoted_storage,
        shared_count_pairs_elided: program.shared_count_pairs_elided,
        instrumented_postconditions: program
            .trust_checks
            .values()
            .flatten()
            .map(|guard| guard.span)
            .collect(),
        instrumented_local_trust: program.instrumented_trust.clone(),
    })
}

fn inline_name(inline: &InlineC) -> String {
    let span = inline.source.span;
    format!("hue_c_{}_{}", span.file, span.start)
}

fn register_inline(types: &mut Types, work: &mut Work, inline: &InlineC) -> Result<(), Diagnostic> {
    let span = inline.source.span;
    let head = types.c_head(&inline.contract, &inline_name(inline), true)?;
    let module = work.foreign.entry(inline.module).or_default();
    let key = (span.file, span.start);
    if let Some((prior, _)) = module.bodies.get(&key) {
        if *prior != head {
            return Err(unsupported(
                span,
                "one C block was instantiated with different native signatures",
            ));
        }
    } else {
        writeln!(types.declarations, "{head};").unwrap();
        module.bodies.insert(key, (head, inline.source.clone()));
        module.origin.get_or_insert(span);
    }
    Ok(())
}

fn split_units(mut definitions: String, starts: &[usize], max_units: usize) -> Vec<String> {
    let unit_count = starts
        .len()
        .div_ceil(FUNCTIONS_PER_UNIT)
        .clamp(1, max_units.clamp(1, MAX_UNITS));
    if unit_count == 1 {
        return vec![definitions];
    }
    let mut units = Vec::with_capacity(unit_count);
    for unit in (1..unit_count).rev() {
        units.push(definitions.split_off(starts[starts.len() * unit / unit_count]));
    }
    definitions.shrink_to_fit();
    units.push(definitions);
    units.reverse();
    units
}

fn ffi_link_name(signature: &Signature) -> &str {
    signature
        .ffi
        .as_ref()
        .map_or(&signature.name, |interface| interface.symbol.as_str())
}

fn ffi_export(signature: &Signature) -> bool {
    signature
        .ffi
        .as_ref()
        .is_some_and(|interface| interface.export)
}

fn function_symbol(function: &Function) -> Cow<'_, str> {
    if explicit_extern(&function.signature) || ffi_export(&function.signature) {
        Cow::Borrowed(ffi_link_name(&function.signature))
    } else {
        Cow::Owned(format!("hue_f{}", function.id))
    }
}

/// This private ABI cannot collide with compiler-generated C helpers even
/// when its adapter is unused. Reserve the entire compiler namespace except
/// the original hosted ABI spelling, also legal for a selected custom module.
pub(crate) fn reserved_thread_copy_symbol(symbol:&str)->bool {
    symbol!="hue_std_thread_dispatch_copy" && (symbol.starts_with("hue_")
        ||symbol.starts_with("HUE_")||plan::compiler_symbol(symbol)||plan::runtime_symbol(symbol))
}

fn explicit_extern(signature: &Signature) -> bool {
    signature
        .foreign
        .is_some_and(|foreign| matches!(foreign.trust, Some(ForeignTrust::Declared { .. })))
}

fn require_assumptions(check: &Check, function: &Function) -> Result<(), Diagnostic> {
    if let Some(message)=check.project.unavailable_provider_message(function.id) {
        let mut error=Diagnostic::error("HUE-R017",message,function.signature.declaration);
        if let Some(span)=check.project.unavailable_provider_explicit_span(function.id) {
            error.related.push(crate::diag::Related{span,message:"selected provider explicitly marks this method unavailable".into()});
        }
        return Err(error);
    }
    let signature = &function.signature;
    let summary = check.summaries.get(function.id);
    let report = check.reports.get(function.id);
    let checked = summary.is_some_and(|summary| {
        !summary.assumes_allocation_success
            && (matches!(
                summary.status,
                VerificationStatus::Verified | VerificationStatus::Unverified
            ) || summary.status == VerificationStatus::Declared && explicit_extern(signature))
    });
    if !checked {
        let mut error = Diagnostic::error(
            "HUE-N002",
            format!(
                "Native output requires a verified definition of `{}`",
                signature.name
            ),
            signature.declaration,
        );
        if let Some(report) = report {
            if let Some(span) = report.allocation_assumptions.first() {
                error.related.push(crate::diag::Related {
                    span: *span,
                    message: "Assumed allocation success here".into(),
                });
            }
        }
        return Err(error);
    }
    Ok(())
}

// The user hook chooses a slot. The runtime, not the hook, establishes
// validity and exclusivity so a buggy selection can only refuse a request.
pub(crate) fn verify_slot_selector(
    function: &Function,
    summary: &crate::FunctionSummary,
    selection: Span,
) -> Option<Diagnostic> {
    let signature = &function.signature;
    let shape = signature.type_params == 0
        && signature.params.len() == 3
        && signature
            .params
            .iter()
            .all(|parameter| parameter.ty == Type::USIZE)
        && signature.ret == Type::USIZE
        && signature.requires.is_empty()
        && signature.ffi.is_none()
        && signature.foreign.is_none()
        && signature.allocation == crate::syntax::AllocationEffect::Free
        && summary.independently_verified()
        && !function.blocks.is_empty();
    if !shape {
        return Some(Diagnostic::error(
            "HUE-M014",
            "Custom slot provider requires a verified plain fn(bytes: u64, alignment: u64, occupied: u64) -> u64 without a precondition",
            selection,
        ));
    }
    // Restrict this first adapter to a scalar, side-effect-free selection
    // policy. Allocation calling this implicit hook cannot invalidate a
    // user-visible fact or recursively allocate from the pool.
    let mut body = function.clone();
    let supported = plan::visit_roots(&mut body, &mut |expr| {
        plan::walk_mut(expr, &mut |expr| match expr.kind {
            E::Int(_)
            | E::Bool(_)
            | E::Local(_)
            | E::Unit
            | E::Not(_)
            | E::Neg(_)
            | E::Binary(..)
            | E::IntBits(..)
            | E::IntCast(_) => Ok(()),
            _ => Err(expr.span),
        })
    });
    supported.err().map(|span| {
        Diagnostic::error(
            "HUE-M014",
            "The custom slot selection hook can only use local scalar computation",
            span,
        )
    })
}

fn slot_provider_source(
    selectors: &BTreeSet<usize>,
    members: &str,
    cases: &str,
    growth: bool,
    external_static: bool,
) -> String {
    let mut declarations = String::new();
    let mut table = String::new();
    for selector in selectors {
        writeln!(
            declarations,
            "extern uint64_t hue_f{selector}(uint64_t, uint64_t, uint64_t);"
        )
        .unwrap();
        writeln!(table, "    {{ UINT64_C({selector}), hue_f{selector} }},").unwrap();
    }
    let memory_header = if external_static { "" } else { "#include <string.h>" };
    let atomic_guard = if external_static {
        "_Static_assert(__atomic_always_lock_free(sizeof(uint64_t), 0), \"static slot occupancy requires lock-free 64-bit atomics\");"
    } else { "" };
    let mut source = format!(
        r#"
#include <stdatomic.h>
#include <stdint.h>
#include <stddef.h>
{memory_header}
#include "program.h"
{atomic_guard}

{declarations}
typedef union {{
    uint8_t unused;
{members}}} hue_c_slot;
_Static_assert(sizeof(hue_c_slot) <= {max_size} && _Alignof(hue_c_slot) <= 16,
    "custom allocator slot layout");

typedef struct {{
    _Atomic uint64_t used;
    hue_c_slot slots[64];
}} hue_c_pool;

static const struct {{
    uint64_t id;
    uint64_t (*choose)(uint64_t, uint64_t, uint64_t);
}} hue_c_selectors[] = {{
{table}}};
static hue_c_pool hue_c_pools[{count}];

static size_t hue_c_provider_pool(uint64_t id) {{
    for (size_t pool = 0; pool < {count}; ++pool)
        if (hue_c_selectors[pool].id == id) return pool;
    __builtin_trap();
}}

// Compare integer addresses before calculating a slot. Subtracting pointers
// belonging to different pool arrays would be undefined C behavior.
static size_t hue_c_issuer_pool(const void *pointer) {{
    const uintptr_t address = (uintptr_t)pointer;
    for (size_t pool = 0; pool < {count}; ++pool) {{
        const uintptr_t start = (uintptr_t)hue_c_pools[pool].slots;
        if (address >= start && address - start < sizeof(hue_c_pools[pool].slots)
            && (address - start) % sizeof(hue_c_slot) == 0)
            return pool;
    }}
    __builtin_trap();
}}

// Return the declared member, not a cast into untyped bytes. In particular
// an array member decays to a pointer to its first element.
static void *hue_c_member(hue_c_slot *slot, uint64_t kind, uint64_t bytes, uint64_t alignment) {{
    switch (kind) {{
{cases}    default: return NULL;
    }}
}}

static void *hue_c_allocate_in_pool(size_t pool, uint64_t kind, uint64_t bytes, uint64_t alignment) {{
    if (bytes > sizeof(hue_c_slot) || alignment > _Alignof(hue_c_slot)) return NULL;
    hue_c_pool *storage = &hue_c_pools[pool];
    uint64_t occupied = atomic_load_explicit(&storage->used, memory_order_relaxed);
    for (;;) {{
        uint64_t slot = hue_c_selectors[pool].choose(bytes, alignment, occupied);
        if (slot >= 64) return NULL;
        const uint64_t mask = UINT64_C(1) << slot;
        if (occupied & mask) return NULL;
        void *payload = hue_c_member(&storage->slots[slot], kind, bytes, alignment);
        if (payload == NULL) return NULL;
        if (atomic_compare_exchange_weak_explicit(&storage->used, &occupied,
                occupied | mask, memory_order_acquire, memory_order_relaxed))
            return payload;
    }}
}}

static void hue_c_release_from_pool(size_t pool, void *pointer) {{
    hue_c_pool *storage = &hue_c_pools[pool];
    const size_t slot = ((uintptr_t)pointer - (uintptr_t)storage->slots) / sizeof(hue_c_slot);
    atomic_fetch_and_explicit(&storage->used, ~(UINT64_C(1) << slot), memory_order_release);
}}

void *hue_c_slot_reserve(uint64_t provider, uint64_t kind, const void *old, uint64_t bytes, uint64_t alignment) {{
    size_t pool = old ? hue_c_issuer_pool(old) : hue_c_provider_pool(provider);
    return hue_c_allocate_in_pool(pool, kind, bytes, alignment);
}}

void *hue_c_slot_alloc(uint64_t provider, uint64_t kind, uint64_t bytes, uint64_t alignment) {{
    return hue_c_allocate_in_pool(hue_c_provider_pool(provider), kind, bytes, alignment);
}}

void hue_c_slot_release(void *pointer) {{
    hue_c_release_from_pool(hue_c_issuer_pool(pointer), pointer);
}}
"#,
        max_size = crate::ir::CUSTOM_SLOT_BYTES,
        count = selectors.len()
    );
    if growth {
        source.push_str(
            r#"
void *hue_c_slot_resize(uint64_t provider, uint64_t kind, void *old, uint64_t initialized,
                        uint64_t bytes, uint64_t alignment) {
    const size_t pool = old ? hue_c_issuer_pool(old) : hue_c_provider_pool(provider);
    if (initialized > bytes || (old == NULL && initialized != 0)) __builtin_trap();
    void *replacement = hue_c_allocate_in_pool(pool, kind, bytes, alignment);
    if (replacement == NULL) return NULL;
    if (old != NULL) {
        memcpy(replacement, old, initialized);
        hue_c_release_from_pool(pool, old);
    }
    return replacement;
}
"#,
        );
    }
    source
}

fn check_assumption_closure(check: &Check, entry: usize) -> Result<(), Diagnostic> {
    if !check.summaries[entry].assumes_foreign_contracts {
        return Ok(());
    }
    // A conditional runtime proof can depend on a callee whose body was erased.
    // Validate the reached proof graph as well as the emitted runtime closure.
    let mut seen = vec![false; check.functions.len()];
    let mut work = vec![entry];
    while let Some(id) = work.pop() {
        if std::mem::replace(&mut seen[id], true) {
            continue;
        }
        require_assumptions(check, &check.functions[id])?;
        let report = &check.reports[id];
        if report.assumes_foreign_contracts
            && report.trusted_c.is_empty()
            && !report
                .reached_calls
                .iter()
                .any(|call| explicit_extern(&check.functions[call.callee].signature))
        {
            return Err(unsupported(
                check.functions[id].signature.declaration,
                "native output needs a trusted C block or trusted FFI declaration for each foreign assumption",
            ));
        }
        work.extend(report.reached_calls.iter().map(|call| call.callee));
    }
    Ok(())
}

fn unsupported(span: Span, reason: impl Into<String>) -> Diagnostic {
    let mut diagnostic = Diagnostic::error("HUE-N003", "Unsupported in this native backend", span);
    diagnostic.reason.push(reason.into());
    diagnostic
}

#[derive(Default)]
struct Work {
    trust_checks: BTreeMap<usize, Vec<plan::TrustCheck>>,
    instrument_trust: bool,
    externs: HashMap<usize, String>,
    ffi_definitions: HashMap<usize, String>,
    foreign: BTreeMap<usize, ModuleC>,
    // Generated Hue functions return a byte for Unit. A C callback with this
    // result type needs a void-returning wrapper, once per referenced function.
    copy_callbacks: BTreeMap<usize, (Type, Span)>,
    void_callbacks: BTreeMap<usize, (Vec<Type>, Span)>,
    archive: bool,
    freestanding: bool,
    firmware_string_layout_only: bool,
    virtual_stack: bool,
    frame_data_locals:BTreeSet<usize>,
    frame_data_colors:BTreeMap<usize,usize>,
    virtual_data_locals:BTreeSet<usize>,
}

impl Work {
    fn function_linkage(&self, signature: &Signature) -> &'static str {
        if self.archive && !ffi_export(signature) {
            "static "
        } else {
            ""
        }
    }
}

#[derive(Default)]
struct ModuleC {
    bodies: BTreeMap<(usize, usize), (String, crate::syntax::CSource)>,
    extern_tags: BTreeSet<String>,
    origin: Option<Span>,
}

fn c_record_tag(record: &Record) -> &str {
    record.name.rsplit("::").next().expect("record name")
}

fn foreign_units(
    check: &Check,
    modules: BTreeMap<usize, ModuleC>,
) -> Result<Vec<ForeignUnit>, Diagnostic> {
    modules
        .into_iter()
        .filter_map(|(id, work)| {
            let config = check.project.c_modules.get(&id);
            let origin = work.origin.or_else(|| {
                config.and_then(|c| {
                    c.blocks
                        .first()
                        .map(|c| c.span)
                        .or_else(|| c.headers.first().map(|(_, span)| *span))
                })
            })?;
            if work.bodies.is_empty()
                && config.is_none_or(|c| c.blocks.is_empty() && c.headers.is_empty())
            {
                return None;
            }
            Some((|| {
                let mut text = String::new();
                if let Some(c) = config {
                    for (path, span) in &c.headers {
                        let path = include_path(path, *span)?;
                        writeln!(text, "#include \"{path}\"").unwrap();
                    }
                    if !c.headers.is_empty() {
                        for tag in &work.extern_tags {
                            writeln!(text, "#define HUE_EXTERNAL_TAG_{tag}").unwrap();
                        }
                    }
                }
                text.push_str("#include \"program.h\"\n");
                if let Some(c) = config {
                    for source in &c.blocks {
                        write_mapped_source(&mut text, &check.sources, source)?;
                    }
                }
                for (_, (head, source)) in work.bodies {
                    writeln!(text, "#line 1 \"hue-generated-c\"\n{head} {{").unwrap();
                    write_mapped_source(&mut text, &check.sources, &source)?;
                    text.push_str("}\n");
                }
                Ok(ForeignUnit { text, origin })
            })())
        })
        .collect()
}

fn include_path(path: &Path, span: Span) -> Result<String, Diagnostic> {
    let Some(path) = path.to_str() else {
        return Err(unsupported(span, "C source paths must be UTF-8"));
    };
    if path.contains(['"', '\r', '\n']) {
        return Err(unsupported(
            span,
            "C source paths cannot contain quotes or line breaks",
        ));
    }
    if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
        return Ok(format!("//{}", unc.replace('\\', "/")));
    }
    Ok(path
        .strip_prefix(r"\\?\")
        .unwrap_or(path)
        .replace('\\', "/"))
}

fn write_mapped_source(
    out: &mut String,
    sources: &Sources,
    source: &crate::syntax::CSource,
) -> Result<(), Diagnostic> {
    let span = source.span;
    let path = include_path(&sources.files[span.file].path, span)?;
    let location = sources.location(span);
    let line = location["line"].as_u64().unwrap_or(1);
    let column = location["column"].as_u64().unwrap_or(1);
    writeln!(out, "#line {line} \"{path}\"").unwrap();
    for _ in 1..column {
        out.push(' ');
    }
    writeln!(out, "{}", source.text).unwrap();
    Ok(())
}

fn utf8_view(ty: &Type) -> bool {
    *ty == Type::String || matches!(ty, Type::Ptr { mutable: false, inner } if **inner == Type::Str)
}

fn tagged_owner(ty: &Type) -> bool {
    matches!(ty, Type::Option(payload) if payload.needs_drop())
        && ty.optional_boxed_payload().is_none()
}

fn projected_place(expr: &Expr) -> bool {
    matches!(
        expr.kind,
        E::Local(_) | E::Deref(_) | E::Index(_, _) | E::Field(..)
    )
}

#[derive(Default)]
struct Types {
    ape: bool,
    /// Public headers are consumed by C++ too.  Internal C translation units
    /// keep the plain C11 spellings so their generated code stays unchanged.
    public_header: bool,
    names: HashMap<Type, String>,
    private_aggregates: HashMap<(Option<(usize, String)>, String), String>,
    c_tags: HashMap<String, usize>,
    c_forwards: BTreeSet<String>,
    declarations: String,
    has_trait_descriptor: bool,
    has_inline_trait: bool,
    has_utf8: bool,
    inline_trait_members: HashMap<Type, usize>,
}

impl Types {
    fn static_assert(&self, expression: &str, message: &str) -> String {
        let keyword = if self.public_header {
            "HUE_STATIC_ASSERT"
        } else {
            "_Static_assert"
        };
        format!("{keyword}({expression}, \"{message}\");")
    }

    fn alignof(&self, ty: &str) -> String {
        if self.public_header {
            format!("HUE_ALIGNOF({ty})")
        } else {
            format!("_Alignof({ty})")
        }
    }

    fn alignas(&self, bytes: u64) -> String {
        if self.public_header {
            format!("HUE_ALIGNAS({bytes})")
        } else {
            format!("_Alignas({bytes})")
        }
    }

    fn name(&mut self, ty: &Type, span: Span) -> Result<String, Diagnostic> {
        if let Some(payload) = ty.boxed_payload().or_else(|| ty.optional_boxed_payload()) {
            return Ok(format!("{} *", self.name(payload, span)?));
        }
        if matches!(ty, Type::TraitRef(_) | Type::TraitOwner(_)) {
            return Ok(self.trait_descriptor().into());
        }
        if matches!(ty, Type::TraitInline(_)) {
            self.define_inline_trait(&[], span)?;
            return Ok("hue_trait_inline".into());
        }
        if *ty == Type::OwnedString {
            return Ok("hue_owned_string".into());
        }
        if matches!(ty, Type::HashMap(_)) {
            return Ok("hue_hash_map".into());
        }
        if tagged_owner(ty)
            || matches!(ty, Type::HeapArray(item) if item.growable_element())
            || matches!(ty, Type::Record(record) if record.native_layout().is_some())
        {
            return self.aggregate(ty, span);
        }
        if ty.needs_drop() {
            return Err(unsupported(
                span,
                format!("native ownership of type `{ty}`"),
            ));
        }
        let name = match ty {
            Type::Unit => "uint8_t".into(),
            Type::Bool => "bool".into(),
            Type::Char => "uint32_t".into(),
            Type::CFloat(32) => "float".into(),
            Type::CFloat(64) => "double".into(),
            Type::Int(Int {
                bits: bits @ (8 | 16 | 32 | 64),
                signed,
            }) => {
                format!("{}int{bits}_t", if *signed { "" } else { "u" })
            }
            ty if utf8_view(ty) => {
                self.aggregate(&Type::Slice(Box::new(owned_string::BYTE)), span)?
            }
            Type::Ptr { inner, .. } if matches!(inner.as_ref(), Type::Slice(_)) => {
                self.aggregate(inner, span)?
            }
            Type::Ptr { .. } if crate::ffi::c_str_view(ty) => self.c_type(ty, span)?,
            Type::RawPtr { inner, .. }
                if matches!(
                    inner.as_ref(),
                    Type::Unit | Type::CStr | Type::COpaque { .. }
                ) =>
            {
                self.c_type(ty, span)?
            }
            Type::RawPtr { mutable, inner } => {
                format!(
                    "{}{} *",
                    self.name(inner, span)?,
                    if *mutable { "" } else { " const" }
                )
            }
            Type::Ptr { inner, .. } => {
                format!("{} *", self.name(inner, span)?)
            }
            Type::Function { .. } if crate::ffi::c_callback_type(ty) => self.c_type(ty, span)?,
            Type::Inline(..)
            | Type::Simd(..)
            | Type::SimdMask(..)
            | Type::DataArray(..)
            | Type::Record(_)
            | Type::Option(_) => self.aggregate(ty, span)?,
            _ => return Err(unsupported(span, format!("runtime value of type `{ty}`"))),
        };
        Ok(name)
    }

    fn trait_descriptor(&mut self) -> &'static str {
        if !std::mem::replace(&mut self.has_trait_descriptor, true) {
            self.declarations.push_str(
                "typedef void (*hue_trait_slot)(void);\n\
                 typedef struct { void *data; const hue_trait_slot *witness; } hue_trait_ref;\n\
                 ",
            );
            let assertion = self.static_assert(
                &format!(
                    "sizeof(hue_trait_ref) == 16 && {} == 8",
                    self.alignof("hue_trait_ref")
                ),
                "Hue trait reference layout",
            );
            writeln!(self.declarations, "{assertion}").unwrap();
        }
        "hue_trait_ref"
    }

    fn define_inline_trait(&mut self, payloads: &[Type], span: Span) -> Result<(), Diagnostic> {
        if self.has_inline_trait {
            return Ok(());
        }
        let bytes = crate::ir::INLINE_TRAIT_PAYLOAD_BYTES;
        let mut members = format!("uint8_t padding[{bytes}];");
        for (index, payload) in payloads.iter().enumerate() {
            if !payload.heap_payload()
                || crate::layout::value(payload).is_none_or(|layout| layout.size > bytes)
            {
                return Err(unsupported(
                    span,
                    "inline trait payload exceeds its native layout",
                ));
            }
            let name = self.name(payload, span)?;
            write!(members, " {name} v{index};").unwrap();
            self.inline_trait_members.insert(payload.clone(), index);
        }
        self.trait_descriptor();
        writeln!(
            self.declarations,
            "typedef struct {{ {} union {{ {members} }} payload; const hue_trait_slot *witness; }} hue_trait_inline;",
            self.alignas(16)
        )
        .unwrap();
        let assertion = self.static_assert(
            &format!(
                "sizeof(hue_trait_inline) == 32 && {} == 16 && offsetof(hue_trait_inline, payload) == 0 && sizeof(((hue_trait_inline *)0)->payload) == 16 && offsetof(hue_trait_inline, witness) == 16",
                self.alignof("hue_trait_inline")
            ),
            "Hue inline trait layout",
        );
        writeln!(self.declarations, "{assertion}").unwrap();
        self.has_inline_trait = true;
        Ok(())
    }

    fn aggregate(&mut self, ty: &Type, span: Span) -> Result<String, Diagnostic> {
        if let Some(name) = self.names.get(ty) {
            return Ok(name.clone());
        }
        let fields = match ty {
            Type::SimdMask(item, n) => {
                let bits = match &**item {
                    Type::CFloat(bits) => *bits,
                    Type::Int(int) => int.bits,
                    _ => return Err(unsupported(span, "invalid mask lane")),
                };
                let align = crate::layout::value(ty)
                    .ok_or_else(|| unsupported(span, "invalid SIMD mask layout"))?
                    .align;
                format!("{} uint{bits}_t items[{n}];", self.alignas(align))
            }
            Type::Simd(item, n) => {
                // Two struct members share the complete common initial
                // sequence (one array). Fixed views address the actual
                // inline array member; existing SIMD lane accesses use
                // the compatible anonymous struct member.
                let payload = self.name(&Type::Inline(item.clone(), *n), span)?;
                let lane = self.name(item, span)?;
                let align = crate::layout::value(ty)
                    .ok_or_else(|| unsupported(span, "invalid SIMD layout"))?
                    .align;
                format!(
                    "{} union {{ {payload} payload; struct {{ {lane} items[{n}]; }}; }};",
                    self.alignas(align)
                )
            }
            Type::Inline(item, n) => {
                // C arrays must have positive size. The dummy element remains inaccessible.
                format!("{} items[{}];", self.name(item, span)?, (*n).max(1))
            }
            Type::Slice(item) | Type::DataArray(item, _) => {
                format!("{} *data; uint64_t len;", self.name(item, span)?)
            }
            Type::HeapArray(item) => {
                let item = self.name(item, span)?;
                format!("{item} *data; uint64_t len; uint64_t cap;")
            }
            Type::Option(payload) => {
                format!("bool present; {} payload;", self.name(payload, span)?)
            }
            Type::Record(record) if record.c_layout.is_some() => {
                return self.c_record(ty, record, span);
            }
            Type::Record(record) => {
                let mut fields = String::new();
                let union = record
                    .enum_payloads
                    .as_ref()
                    .is_some_and(|variants| variants.iter().any(Option::is_some));
                for (i, field) in record.fields.iter().enumerate() {
                    if i == 1 && union {
                        fields.push_str("union { ");
                    }
                    if i == 0
                        && record.minimum_align.is_some()
                        && let Some(layout) = record.native_layout()
                    {
                        write!(fields, "{} ", self.alignas(layout.align)).unwrap();
                    }
                    write!(fields, "{} f{i}; ", self.name(&field.ty, span)?).unwrap();
                }
                if union {
                    fields.push_str("}; ");
                }
                if fields.is_empty() {
                    fields.push_str("uint8_t empty;");
                }
                fields
            }
            _ => return Err(unsupported(span, format!("runtime layout of `{ty}`"))),
        };
        // Match the private C types of layout-independent specializations.
        // Keep separately declared records distinct for C alias analysis.
        let declaration = match ty {
            Type::Record(record) => Some((record.module, record.name.clone())),
            _ => None,
        };
        let key = (declaration, fields);
        let name = match self.private_aggregates.get(&key) {
            Some(name) => name.clone(),
            None => {
                let name = format!("hue_t{}", self.names.len());
                let fields = &key.1;
                writeln!(self.declarations, "typedef struct {{ {fields} }} {name};").unwrap();
                self.private_aggregates.insert(key, name.clone());
                name
            }
        };
        if matches!(ty, Type::Simd(..)) {
            let layout =
                crate::layout::value(ty).ok_or_else(|| unsupported(span, "invalid SIMD layout"))?;
            let assertion=self.static_assert(&format!("sizeof({name}) == {} && {} == {} && offsetof({name}, payload)==0 && offsetof({name}, items)==0",layout.size,self.alignof(&name),layout.align),"Hue SIMD payload layout");
            writeln!(self.declarations, "{assertion}").unwrap();
        }
        if matches!(ty, Type::HeapArray(_)) {
            let assertion = self.static_assert(
                &format!(
                    "sizeof({name}) == 24 && {} == 8 && offsetof({name}, len) == 8 && offsetof({name}, cap) == 16",
                    self.alignof(&name)
                ),
                "Hue growable array layout",
            );
            writeln!(self.declarations, "{assertion}").unwrap();
        }
        if let Type::Record(record) = ty
            && (self.ape
                || record.minimum_align.is_some()
                || record.enum_payloads.is_some()
                || record.scheduled_task)
        {
            let Some(layout) = record.native_layout() else {
                if self.ape {
                    return Err(unsupported(
                        span,
                        "target 'ape' needs a known record layout",
                    ));
                }
                self.names.insert(ty.clone(), name.clone());
                return Ok(name);
            };
            let assertion = self.static_assert(
                &format!(
                    "sizeof({name}) == {} && {} == {}",
                    layout.size,
                    self.alignof(&name),
                    layout.align
                ),
                "Hue record layout",
            );
            writeln!(self.declarations, "{assertion}").unwrap();
            for (field, offset) in layout.offsets.iter().enumerate() {
                let assertion = self.static_assert(
                    &format!("offsetof({name}, f{field}) == {offset}"),
                    "Hue field layout",
                );
                writeln!(self.declarations, "{assertion}").unwrap();
            }
        }
        self.names.insert(ty.clone(), name.clone());
        Ok(name)
    }

    fn interface_identifier<'a>(&self, name: &'a str, span: Span) -> Result<&'a str, Diagnostic> {
        // Preserve ordinary C-only code generation. A dual-language header
        // must additionally avoid C++17 keywords and alternative tokens.
        if self.public_header
            && matches!(
                name,
                "alignas"
                    | "alignof"
                    | "and"
                    | "and_eq"
                    | "asm"
                    | "bitand"
                    | "bitor"
                    | "catch"
                    | "char16_t"
                    | "char32_t"
                    | "class"
                    | "compl"
                    | "constexpr"
                    | "const_cast"
                    | "decltype"
                    | "delete"
                    | "dynamic_cast"
                    | "explicit"
                    | "export"
                    | "friend"
                    | "mutable"
                    | "namespace"
                    | "new"
                    | "noexcept"
                    | "not"
                    | "not_eq"
                    | "nullptr"
                    | "operator"
                    | "or"
                    | "or_eq"
                    | "private"
                    | "protected"
                    | "public"
                    | "reinterpret_cast"
                    | "static_assert"
                    | "static_cast"
                    | "template"
                    | "this"
                    | "thread_local"
                    | "throw"
                    | "try"
                    | "typeid"
                    | "typename"
                    | "using"
                    | "virtual"
                    | "wchar_t"
                    | "xor"
                    | "xor_eq"
            )
        {
            return Err(unsupported(
                span,
                format!("'{name}' is reserved in C++17; choose a portable interface name"),
            ));
        }
        c_identifier(name, span)
    }

    fn c_record(&mut self, ty: &Type, record: &Record, span: Span) -> Result<String, Diagnostic> {
        let tag = self.interface_identifier(c_record_tag(record), span)?;
        if self
            .c_tags
            .insert(tag.into(), record.module)
            .is_some_and(|module| module != record.module)
        {
            return Err(unsupported(
                span,
                format!("more than one C record declares the tag `{tag}`"),
            ));
        }
        let name = format!("struct {tag}");
        let layout = record.c_layout.as_ref().expect("C-layout record");
        if record.fields.is_empty() {
            return Err(unsupported(
                span,
                "a native C-layout record needs at least one field",
            ));
        }
        let mut fields = String::new();
        let mut field_types = String::new();
        for field in &record.fields {
            let identifier = self.interface_identifier(&field.name, span)?;
            let mut field_ty = &field.ty;
            let mut arrays = String::new();
            while let Type::Inline(inner, count) = field_ty {
                write!(arrays, "[{count}]").unwrap();
                field_ty = inner;
            }
            let element = self.c_type(field_ty, span)?;
            write!(fields, "{element} {identifier}{arrays}; ").unwrap();
            let pointer = if arrays.is_empty() {
                format!("{element} *")
            } else {
                format!("{element} (*){arrays}")
            };
            writeln!(
                field_types,
                "#ifdef __cplusplus\nstatic_assert(std::is_same<decltype(&(({name} *)0)->{identifier}), {pointer}>::value, \"Hue field type of {tag}.{identifier}\");\n#else\n_Static_assert(_Generic(&(({name} *)0)->{identifier}, {pointer}: 1, default: 0), \"Hue field type of {tag}.{identifier}\");\n#endif"
            )
            .unwrap();
        }
        writeln!(
            self.declarations,
            "#ifndef HUE_EXTERNAL_TAG_{tag}\n#define HUE_EXTERNAL_TAG_{tag}\n{name} {{ {fields}}};\n#endif"
        )
        .unwrap();
        let assertion = self.static_assert(
            &format!("sizeof({name}) == {}", layout.size),
            &format!("Hue size of {tag}"),
        );
        writeln!(self.declarations, "{assertion}").unwrap();
        let assertion = self.static_assert(
            &format!("{} == {}", self.alignof(&name), layout.align),
            &format!("Hue alignment of {tag}"),
        );
        writeln!(self.declarations, "{assertion}").unwrap();
        for (field, offset) in record.fields.iter().zip(&layout.offsets) {
            let assertion = self.static_assert(
                &format!("offsetof({name}, {}) == {offset}", field.name),
                &format!("Hue offset of {tag}.{}", field.name),
            );
            writeln!(self.declarations, "{assertion}").unwrap();
        }
        self.declarations.push_str(&field_types);
        self.names.insert(ty.clone(), name.clone());
        Ok(name)
    }

    fn c_type(&mut self, ty: &Type, span: Span) -> Result<String, Diagnostic> {
        match ty {
            // Private, trusted export only: the ABI is one pointer, while
            // the generated definition retains Hue's actual typed storage.
            ty if !self.public_header && ty.is_opaque_owner_transfer() => self.name(ty, span),
            ty if !self.public_header && ty.is_private_record_loan() => {
                let Type::RawPtr { inner, .. } = ty else { unreachable!() };
                Ok(format!("{} *", self.name(inner, span)?))
            },
            ty if !self.public_header && ty.is_opaque_owner_borrow() => {
                let Type::RawPtr { inner, .. } = ty else { unreachable!() };
                Ok(format!("{} const *", self.name(inner, span)?))
            },
            Type::Unit => Ok("void".into()),
            Type::Bool | Type::Int(_) | Type::CFloat(_) => self.name(ty, span),
            Type::CStr => Ok("char".into()),
            Type::Record(record) if record.c_layout.is_some() => self.name(ty, span),
            Type::Inline(..) if crate::ffi::type_layout(ty).is_some() => self.name(ty, span),
            Type::Ptr { mutable, inner } | Type::RawPtr { mutable, inner } => {
                let base = if let Type::COpaque { tag, is_union, .. } = inner.as_ref() {
                    let tag = self.interface_identifier(tag, span)?;
                    let kind = if *is_union { "union" } else { "struct" };
                    if self.c_forwards.insert(tag.into()) {
                        writeln!(self.declarations, "{kind} {tag};").unwrap();
                    }
                    format!("{kind} {tag}")
                } else {
                    self.c_type(inner, span)?
                };
                Ok(format!("{base}{} *", if *mutable { "" } else { " const" }))
            }
            Type::Function { params, ret, .. } if crate::ffi::c_callback_type(ty) => {
                if let Some(name) = self.names.get(ty) {
                    return Ok(name.clone());
                }
                let result = self.c_type(ret, span)?;
                let parameters = if params.is_empty() {
                    "void".to_owned()
                } else {
                    params
                        .iter()
                        .map(|param| match self.c_slice_data(param, span)? {
                            Some(data) => Ok(format!("{data}, uint64_t")),
                            None => self.c_type(param, span),
                        })
                        .collect::<Result<Vec<_>, _>>()?
                        .join(", ")
                };
                let name = format!("hue_t{}", self.names.len());
                writeln!(
                    self.declarations,
                    "typedef {result} (*{name})({parameters});"
                )
                .unwrap();
                self.names.insert(ty.clone(), name.clone());
                Ok(name)
            }
            _ => Err(unsupported(
                span,
                format!("C boundary value of type `{ty}`"),
            )),
        }
    }

    fn c_slice_data(&mut self, ty: &Type, span: Span) -> Result<Option<String>, Diagnostic> {
        let Some(element) = crate::ffi::c_slice_element(ty) else {
            return Ok(None);
        };
        let name = self.c_type(element, span)?;
        let qualifier = if matches!(ty, Type::Ptr { mutable: true, .. }) {
            ""
        } else {
            "const "
        };
        Ok(Some(format!("{qualifier}{name} *")))
    }

    fn c_head(
        &mut self,
        signature: &Signature,
        symbol: &str,
        named: bool,
    ) -> Result<String, Diagnostic> {
        let symbol = self.interface_identifier(symbol, signature.declaration)?;
        let result = self.c_type(&signature.ret, signature.declaration)?;
        let mut head = format!("{result} {symbol}(");
        if signature.params.is_empty() {
            head.push_str("void");
        }
        for (index, parameter) in signature.params.iter().enumerate() {
            if index != 0 {
                head.push_str(", ");
            }
            if let Some(data) = self.c_slice_data(&parameter.ty, parameter.span)? {
                if named {
                    let identifier = self.interface_identifier(&parameter.name, parameter.span)?;
                    write!(
                        head,
                        "{data} const {identifier}_data, const uint64_t {identifier}_len"
                    )
                    .unwrap();
                } else {
                    write!(head, "{data}, uint64_t").unwrap();
                }
            } else {
                head.push_str(&self.c_type(&parameter.ty, parameter.span)?);
                if named {
                    let identifier = self.interface_identifier(&parameter.name, parameter.span)?;
                    write!(head, " {identifier}").unwrap();
                }
            }
        }
        head.push(')');
        Ok(head)
    }
}

fn c_identifier(name: &str, span: Span) -> Result<&str, Diagnostic> {
    let Some((first, rest)) = name.as_bytes().split_first() else {
        return Err(unsupported(span, "C identifiers must be nonempty"));
    };
    if !(first.is_ascii_alphabetic() || *first == b'_')
        || rest
            .iter()
            .any(|byte| !byte.is_ascii_alphanumeric() && *byte != b'_')
        || matches!(
            name,
            "auto"
                | "break"
                | "case"
                | "char"
                | "const"
                | "continue"
                | "default"
                | "do"
                | "double"
                | "else"
                | "enum"
                | "extern"
                | "float"
                | "for"
                | "goto"
                | "if"
                | "inline"
                | "int"
                | "long"
                | "register"
                | "restrict"
                | "return"
                | "short"
                | "signed"
                | "sizeof"
                | "static"
                | "struct"
                | "switch"
                | "typedef"
                | "union"
                | "unsigned"
                | "void"
                | "volatile"
                | "while"
                | "_Alignas"
                | "_Alignof"
                | "_Atomic"
                | "_Bool"
                | "_Complex"
                | "_Generic"
                | "_Imaginary"
                | "_Noreturn"
                | "_Static_assert"
                | "_Thread_local"
                | "bool"
                | "true"
                | "false"
        )
    {
        return Err(unsupported(
            span,
            format!("`{name}` is not a usable C identifier"),
        ));
    }
    Ok(name)
}

// C11 aggregate initializer for independently selected immutable tables.
// Preserve finite float literal bits with exact hexadecimal floating literals;
// non-finite values and ABI-record fields conservatively retain ordinary lowering.
fn constant_c_initializer(expr:&Expr)->Option<String>{
    match (&expr.kind,&expr.ty){
        (E::Array(items),Type::Inline(..))=>Some(format!("{{.items={{{}}}}}",items.iter().map(constant_c_initializer).collect::<Option<Vec<_>>>()?.join(","))),
        (E::Record(fields),Type::Record(record)) if record.c_layout.is_none()=>{
            let values=fields.iter().map(|(i,e)|Some(format!(".{}={}",field_name(&expr.ty,*i),constant_c_initializer(e)?))).collect::<Option<Vec<_>>>()?;
            Some(format!("{{{}}}",values.join(",")))
        }
        (_,Type::Int(i))=>{
            let bits=constant_tables::bits(expr,&expr.ty)?;
            if i.signed{
                let shift=64-i.bits;let value=((bits<<shift)as i64)>>shift;
                Some(if value==i64::MIN{"INT64_MIN".into()}else if value<0{format!("(-INT64_C({}))",value.unsigned_abs())}else{format!("INT64_C({value})")})
            }else{Some(format!("UINT64_C({bits})"))}
        }
        (E::Bool(value),Type::Bool)=>Some(value.to_string()),
        (E::Char(value),Type::Char)=>Some(format!("UINT32_C({})",*value as u32)),
        (_,Type::CFloat(32))=>{
            let bits=u32::try_from(constant_tables::bits(expr,&expr.ty)?).ok()?;
            let exponent=(bits>>23)&255; if exponent==255{return None;}
            let sign=if bits>>31!=0{"-"}else{""};let leading=if exponent==0{0}else{1};
            Some(format!("{sign}0x{leading}.{:06x}p{}f",(bits&0x7fffff)<<1,if exponent==0{-126}else{exponent as i32-127}))
        }
        (_,Type::CFloat(64))=>{
            let bits=constant_tables::bits(expr,&expr.ty)?;let exponent=(bits>>52)&2047;if exponent==2047{return None;}
            let sign=if bits>>63!=0{"-"}else{""};let leading=if exponent==0{0}else{1};
            Some(format!("{sign}0x{leading}.{:013x}p{}",bits&0xfffffffffffff,if exponent==0{-1022}else{exponent as i32-1023}))
        }
        _=>None,
    }
}

// Large, fully literal unsigned scalar arrays are values, not a series of
// observable writes. Use one read-only C aggregate and copy it into the
// normal fresh temporary. In particular, embedded shader words should not
// create tens of thousands of scalar instructions for the C optimizer.
// Restrict this to exact-width native unsigned integers and literal elements;
// nonliteral and small arrays keep their original evaluation order and path.
fn unsigned_array_initializer(expr: &Expr) -> Option<String> {
    let (E::Array(elements), Type::Inline(item, count))=(&expr.kind,&expr.ty) else{return None};
    let Type::Int(int)=item.as_ref() else{return None};
    if int.signed || !matches!(int.bits,8|16|32|64) || *count<128 || elements.len()!=*count {
        return None;
    }
    let mut initializer=String::from("{.items={");
    for (i,element) in elements.iter().enumerate() {
        if &element.ty!=item.as_ref(){return None;}
        let E::Int(value)=element.kind else{return None};
        let value=u64::try_from(value).ok()?;
        if int.bits<64 && value>=(1u64<<int.bits){return None;}
        if i!=0{initializer.push(',');}
        // Keep the C source readable and within conventional line limits.
        if i%16==0{initializer.push('\n');}
        write!(initializer,"UINT64_C({value})").unwrap();
    }
    initializer.push_str("\n}}");
    Some(initializer)
}

struct Body<'a> {
    out: &'a mut String,
    types: &'a mut Types,
    work: &'a mut Work,
    trait_tables: &'a BTreeMap<Vec<usize>, (usize, Span)>,
    temporary: usize,
    allocator: crate::ir::AllocatorMode,
    slot_layout: Option<plan::SlotLayout<'a>>,
    promoted_tables: BTreeSet<usize>,
}

impl Body<'_> {
    fn function(
        &mut self,
        function: &Function,
        declarations: &mut String,
        simd: Option<crate::resolve::SimdAdd>,
        simd_noalias: bool,
        promote_tables: bool,
    ) -> Result<(), Diagnostic> {
        let (frame_data,virtual_data)=data_stack_placements(function,self.work.virtual_stack);
        self.work.frame_data_colors=if promote_tables{frame_reuse::colors(function,&frame_data)}else{BTreeMap::new()};
        self.work.frame_data_locals=frame_data;
        self.work.virtual_data_locals=virtual_data;
        let signature = &function.signature;
        let params = signature.params.len();
        let ffi = signature.ffi.is_some();
        let ret = if ffi {
            self.types.c_type(&signature.ret, signature.declaration)?
        } else {
            self.types.name(&signature.ret, signature.declaration)?
        };
        let symbol = function_symbol(function);
        let linkage = self.work.function_linkage(signature);
        let mut head = format!("{linkage}{ret} {symbol}(");
        if params == 0 {
            head.push_str("void");
        }
        for (i, param) in signature.params.iter().enumerate() {
            if i != 0 {
                head.push_str(", ");
            }
            if ffi && param.ty.is_native_byte_span() {
                write!(head, "const uint8_t *v{i}_data, uint64_t v{i}_len").unwrap();
            } else {
                let ty = if ffi {
                    self.types.c_type(&param.ty, param.span)?
                } else {
                    self.types.name(&param.ty, param.span)?
                };
                write!(head, "{ty} v{i}").unwrap();
            }
        }
        head.push(')');
        if !ffi {
            writeln!(declarations, "{head};").unwrap();
        }
        writeln!(self.out, "{head} {{").unwrap();
        for (i,param) in signature.params.iter().enumerate() {
            if ffi && param.ty.is_native_byte_span() {
                let ty=self.types.name(&param.ty,param.span)?;
                writeln!(self.out,"    {ty} v{i} = {{ .data=v{i}_data, .len=v{i}_len }};").unwrap();
            }
        }
        if let Some(simd) = simd {
            use crate::resolve::SimdAdd;
            let (mut a, b, mut out, len) = match simd {
                SimdAdd::Array(extent) => ("v0.items", "v1.items", "v2->items", extent.to_string()),
                SimdAdd::Slices => ("v0.data", "v1.data", "v2.data", "v2.len".to_owned()),
                SimdAdd::InPlaceSlice => ("v1.data", "v0.data", "v1.data", "v1.len".to_owned()),
            };
            if simd_noalias {
                // All destination accesses, including the in-place read,
                // are based on this one block-scoped restricted pointer.
                // Readers may alias each other; no other calls or memory
                // accesses occur in the matched body.
                writeln!(self.out, "    float *restrict hue_out = {out};").unwrap();
                if matches!(simd, SimdAdd::InPlaceSlice) {
                    a = "hue_out";
                }
                out = "hue_out";
            }
            // Copy by bytes, not by a vector pointer cast: the Hue array
            // guarantees only f32 alignment and no vector aliasing type.
            writeln!(
                self.out,
                r#"    typedef float hue_f32x4 __attribute__((vector_size(16)));
    const uint64_t len = {len};
    const uint64_t packed = len & ~UINT64_C(3);
    uint64_t i = 0;
    for (; i < packed; i += 4) {{
        hue_f32x4 a, b, sum;
        __builtin_memcpy(&a, &{a}[i], 16);
        __builtin_memcpy(&b, &{b}[i], 16);
        sum = a + b;
        __builtin_memcpy(&{out}[i], &sum, 16);
    }}
    for (; i < len; ++i) {out}[i] = {a}[i] + {b}[i];
}}"#,
            )
            .unwrap();
            return Ok(());
        }
        let candidates = if promote_tables {constant_tables::collect(function)}else{HashMap::new()};
        let mut initializers=HashMap::new();
        for block in &function.blocks{for instruction in &block.instructions{
            if let I::Live(id,Some(expr))=&instruction.kind && candidates.contains_key(id) && let Some(initializer)=constant_c_initializer(expr){initializers.insert(*id,initializer);}
        }}
        for (i, local) in function.locals.iter().enumerate().skip(params) {
            let ty = self.types.name(&local.ty, local.span)?;
            if let Some(initializer)=initializers.remove(&i){
                self.promoted_tables.insert(i);
                writeln!(self.out,"    static const {ty} v{i} = {initializer};").unwrap();
                continue;
            }
            let initializer = if local.ty.needs_drop() {
                if local.ty.boxed_payload().is_some() || local.ty.optional_boxed_payload().is_some()
                {
                    " = NULL"
                } else {
                    " = {0}"
                }
            } else {
                ""
            };
            writeln!(self.out, "    {ty} v{i}{initializer};").unwrap();
            if let Type::DataArray(item, capacity) = &local.ty {
                let item = self.types.name(item, local.span)?;
                if self.work.virtual_data_locals.contains(&i) {
                    writeln!(self.out, "    hue_data_stack_region hue_data_region_v{i} = {{0}};").unwrap();
                    continue;
                }
                // Equal typed, noninterfering native-frame regions may share a
                // declaration. Virtual and freestanding backing stay separate.
                if self.work.frame_data_colors.contains_key(&i){continue;}
                let storage=if self.work.frame_data_locals.contains(&i){""}else{"static "};
                writeln!(
                    self.out,
                    "    {storage}{item} hue_data_stack_v{i}[{}];",
                    (*capacity).max(1)
                )
                .unwrap();
            }
        }
        let mut pending = vec![0];
        let mut emitted = vec![false; function.blocks.len()];
        while let Some(id) = pending.pop() {
            if std::mem::replace(&mut emitted[id], true) {
                continue;
            }
            self.temporary = 0;
            writeln!(self.out, "b{id}: {{").unwrap();
            let block = &function.blocks[id];
            self.allocator = block.allocator;
            for instruction in &block.instructions {
                self.instruction(instruction, function)?;
            }
            match &block.end {
                Terminator::Goto(next) => {
                    writeln!(self.out, "    goto b{next};").unwrap();
                    pending.push(*next);
                }
                Terminator::Branch { condition, yes, no } => {
                    if self.work.virtual_stack && let Some(fill)=bulk_stack::recognize(function,id)
                        && matches!(fill.array.kind,E::Local(local) if self.work.virtual_data_locals.contains(&local)) {
                        let cursor=self.place(fill.cursor)?;
                        let bound=self.value(fill.bound)?;
                        let array=self.place(fill.array)?;
                        let E::Local(local)=fill.array.kind else{unreachable!()};
                        let Type::DataArray(_,capacity)=fill.array.ty else{unreachable!()};
                        writeln!(self.out,"    if ({cursor} < {bound}) {{").unwrap();
                        let count=self.temp("uint64_t",Some(&format!("{bound} - {cursor}")));
                        writeln!(self.out,"        if ({array}.len > UINT64_C({capacity}) || {count} > UINT64_C({capacity}) - {array}.len) __builtin_trap();").unwrap();
                        if fill.uniform_byte {
                            let value=self.value(fill.value)?;
                            writeln!(self.out,"        hue_ds_fill_u8(&hue_data_region_v{local}, {array}.len, {count}, (uint8_t)({value}));").unwrap();
                            writeln!(self.out,"        {array}.len += {count}; {cursor} = {bound};").unwrap();
                        } else {
                            writeln!(self.out,"        if (!hue_ds_prefix(&hue_data_region_v{local}, ({array}.len + {count}) * sizeof(*{array}.data))) __builtin_trap();").unwrap();
                            writeln!(self.out,"        for (; {cursor} < {bound}; ++{cursor}) {{").unwrap();
                            if let Some(binder)=fill.binder {writeln!(self.out,"            v{binder} = {cursor};").unwrap();}
                            let value=self.value(fill.value)?;
                            writeln!(self.out,"            {array}.data[{array}.len++] = {value};\n        }}").unwrap();
                        }
                        if let Some(binder)=fill.binder {writeln!(self.out,"        v{binder} = {cursor};").unwrap();}
                        writeln!(self.out,"    }}\n    goto b{};",fill.exit).unwrap();
                        pending.push(fill.exit);
                        self.out.push_str("}\n");
                        continue;
                    }
                    let condition = self.value(condition)?;
                    writeln!(
                        self.out,
                        "    if ({condition}) goto b{yes}; else goto b{no};"
                    )
                    .unwrap();
                    pending.extend([*no, *yes]);
                }
                Terminator::Return(value) => {
                    let value = self.value(value)?;
                    if ffi && signature.ret == Type::Unit {
                        writeln!(self.out, "    (void)({value}); return;").unwrap();
                    } else {
                        writeln!(self.out, "    return {value};").unwrap();
                    }
                }
                Terminator::Unreachable | Terminator::RequirementFailed => {
                    self.out.push_str("    abort();\n")
                }
            }
            self.out.push_str("}\n");
        }
        self.out.push_str("}\n");
        Ok(())
    }

    fn instruction(&mut self, instr: &Instr, function: &Function) -> Result<(), Diagnostic> {
        match &instr.kind {
            I::Live(
                id,
                Some(Expr {
                    kind: E::DataArray(elements),
                    ty,
                    span,
                }),
            ) => {
                let Type::DataArray(_, capacity) = ty else {
                    return Err(unsupported(*span, "invalid data-stack initializer layout"));
                };
                if elements.len() > *capacity {
                    return Err(unsupported(
                        *span,
                        "data-stack initializer exceeds its region",
                    ));
                }
                let name = self.types.name(ty, *span)?;
                if self.work.virtual_data_locals.contains(id) {
                    let Type::DataArray(item, _) = ty else { unreachable!() };
                    let item = self.types.name(item, *span)?;
                    writeln!(self.out, "    v{id} = ({name}){{ hue_ds_begin(&hue_data_region_v{id}), UINT64_C({}) }};", elements.len()).unwrap();
                    if !elements.is_empty() {
                        writeln!(self.out, "    if (!hue_ds_prefix(&hue_data_region_v{id}, sizeof({item}) * UINT64_C({}))) __builtin_trap();", elements.len()).unwrap();
                    }
                    for (index, element) in elements.iter().enumerate() {
                        let value = self.value(element)?;
                        writeln!(self.out, "    v{id}.data[{index}] = {value};").unwrap();
                    }
                } else {
                    let storage=self.work.frame_data_colors.get(id).copied().unwrap_or(*id);
                    for (index, element) in elements.iter().enumerate() {
                        let value = self.value(element)?;
                        writeln!(self.out, "    hue_data_stack_v{storage}[{index}] = {value};").unwrap();
                    }
                    writeln!(self.out, "    v{id} = ({name}){{ hue_data_stack_v{storage}, UINT64_C({}) }};", elements.len()).unwrap();
                }
            }
            I::Live(id, Some(value)) => {
                if self.promoted_tables.contains(id){return Ok(());}
                let value = self.value(value)?;
                writeln!(self.out, "    v{id} = {value};").unwrap();
            }
            I::Eval(value) if value.ty.needs_drop() => {
                let owned = self.value(value)?;
                self.drop_owned_value(&owned, &value.ty);
            }
            I::Eval(value) => {
                let value = self.value(value)?;
                writeln!(self.out, "    (void)({value});").unwrap();
            }
            I::Store { place, value, op } => {
                let destination = self.place(place)?;
                if place.owner_refill(*op, value) {
                    // Verified vacant. The ordinary move clears the source;
                    // subsequent cleanup sees only the destination owner.
                    let moved = self.value(value)?;
                    writeln!(self.out, "    {destination} = {moved};").unwrap();
                    return Ok(());
                }
                if place.owner_unbox(*op,value) {
                    let E::Deref(boxed)=&value.kind else{unreachable!()};
                    let pointer=self.value(boxed)?;
                    writeln!(self.out,"    {destination} = *({pointer});").unwrap();
                    self.drop_owner(&pointer);
                    return Ok(());
                }
                if place.owner_projection_replace(*op,value) {
                    let moved=self.value(value)?;
                    self.drop_owned_value(&destination,&place.ty);
                    writeln!(self.out,"    {destination} = {moved};").unwrap();
                    return Ok(());
                }
                if place.ty.needs_drop() || matches!(place.ty, Type::DataArray(..)) {
                    return Err(unsupported(instr.span, "assignment to an owning value"));
                }
                if native_c_array(place) {
                    if *op != AssignOp::Set {
                        return Err(unsupported(instr.span, "compound store to a C array"));
                    }
                    let address = self.temp("void *", Some(&format!("&({destination})")));
                    let value = self.value(value)?;
                    let ty = self.types.name(&place.ty, place.span)?;
                    writeln!(
                        self.out,
                        "    memmove({address}, &({value}), sizeof({ty}));"
                    )
                    .unwrap();
                    return Ok(());
                }
                let operator = match op {
                    AssignOp::Set => "",
                    AssignOp::Add => "+",
                    AssignOp::Sub => "-",
                    AssignOp::Mul => "*",
                    AssignOp::Div => "/",
                    AssignOp::Rem => "%",
                };
                if !has_effect(value) {
                    let value = self.value(value)?;
                    writeln!(self.out, "    {destination} {operator}= {value};").unwrap();
                    return Ok(());
                }

                // The right operand can replace both the selected value and a
                // pointer or index used by the destination expression.
                let address = self.save_address(place, &destination)?;
                let old = (*op != AssignOp::Set)
                    .then(|| self.snapshot(place, &format!("*{address}")))
                    .transpose()?;
                let value = self.value(value)?;
                if let Some(old) = old {
                    writeln!(self.out, "    *{address} = {old} {operator} {value};").unwrap();
                } else {
                    writeln!(self.out, "    *{address} = {value};").unwrap();
                }
            }
            I::End(id) if self.work.virtual_data_locals.contains(id) => {
                writeln!(self.out, "    hue_ds_end(&hue_data_region_v{id});").unwrap();
            }
            I::End(id) if function.locals[*id].ty.needs_drop() => {
                let ty = &function.locals[*id].ty;
                self.drop_owned_value(&format!("v{id}"), ty);
                self.clear_owner(*id, ty, instr.span)?;
            }
            I::Live(_, None)
            | I::End(_)
            | I::Assert(_)
            | I::AssertProof(_)
            | I::AssertMethodCoverage(_)
            | I::ApplyContract { .. } => {}
            I::Trust(condition, _) if self.work.instrument_trust => {
                let condition = self.value(condition)?;
                writeln!(self.out, "    if (!({condition})) __builtin_trap();").unwrap();
            }
            I::Trust(_, _) => {}
            I::UncheckedRead(..) => unreachable!("native planning lowers unchecked reads"),
            I::Destroy(value) => {
                let owned = self.value(value)?;
                self.drop_owned_value(&owned, &value.ty);
            }
        }
        Ok(())
    }

    fn temp(&mut self, ty: &str, value: Option<&str>) -> String {
        let id = self.temporary;
        self.temporary += 1;
        if let Some(value) = value {
            writeln!(self.out, "    {ty} t{id} = {value};").unwrap();
        } else {
            writeln!(self.out, "    {ty} t{id};").unwrap();
        }
        format!("t{id}")
    }

    fn drop_owner(&mut self, value: &str) {
        let release = if self.slot_layout.is_some() {
            "hue_c_slot_release"
        } else if self.work.freestanding {
            if self.work.firmware_string_layout_only {
                // The admitted closure cannot acquire a nonnull heap owner.
                // Never silently accept or release unexpected backing storage.
                writeln!(self.out, "    if ({value} != NULL) __builtin_trap();").unwrap();
            }
            // Existing provider-free firmware has no storage to release.
            return;
        } else {
            "free"
        };
        writeln!(self.out, "    if ({value} != NULL) {release}({value});").unwrap();
    }

    fn drop_owned_value(&mut self, value: &str, ty: &Type) {
        if self.work.firmware_string_layout_only {
            // Reject unexpected backing before reading a nested boxed payload
            // or iterating an owned array. The normal active-tag checks below
            // still guard every enum/Option field before it is inspected.
            if ty.boxed_payload().is_some() || ty.optional_boxed_payload().is_some() {
                self.drop_owner(value);
                return;
            }
            if matches!(ty, Type::HeapArray(_) | Type::OwnedString | Type::TraitOwner(_)) {
                self.drop_owner(&format!("({value}).data"));
                return;
            }
        }
        if let Some(payload) = ty.boxed_payload().or_else(|| ty.optional_boxed_payload())
            && payload.needs_drop() {
            writeln!(self.out, "    if ({value} != NULL) {{").unwrap();
            self.drop_owned_value(&format!("(*({value}))"), payload);
            self.out.push_str("    }\n");
            self.drop_owner(value);
            return;
        }
        match ty {
            Type::Option(payload) if tagged_owner(ty) => {
                writeln!(self.out, "    if (({value}).present) {{").unwrap();
                self.drop_owned_value(&format!("({value}).payload"), payload);
                self.out.push_str("    }\n");
            }
            Type::Record(record) => {
                if let Some(variants)=&record.enum_payloads {
                    let tag_name=field_name(ty,0);
                    for (tag, field) in variants.iter().enumerate() {
                        if let Some(index)=field && record.fields[*index].ty.needs_drop() {
                            let name=field_name(ty,*index);
                            writeln!(self.out,"    if (({value}).{tag_name} == {tag}) {{").unwrap();
                            self.drop_owned_value(&format!("({value}).{name}"),&record.fields[*index].ty);
                            self.out.push_str("    }\n");
                        }
                    }
                } else {
                    for (index, field) in record.fields.iter().enumerate().rev() {
                        if field.ty.needs_drop() {
                            let name = field_name(ty, index);
                            self.drop_owned_value(&format!("({value}).{name}"), &field.ty);
                        }
                    }
                }
            }
            Type::HashMap(_) => writeln!(self.out, "    hue_hash_map_drop(&({value}));").unwrap(),
            Type::OwnedString | Type::TraitOwner(_) => self.drop_owner(&format!("({value}).data")),
            Type::HeapArray(item) => {
                if matches!(item.as_ref(), Type::TraitOwner(_)) {
                    let len = self.temp("uint64_t", Some(&format!("({value}).len")));
                    writeln!(self.out, "    while ({len} != 0) {{").unwrap();
                    writeln!(self.out, "        --{len};").unwrap();
                    self.drop_owner(&format!("({value}).data[{len}].data"));
                    self.out.push_str("    }\n");
                }
                self.drop_owner(&format!("({value}).data"));
            }
            _ => self.drop_owner(value),
        }
    }

    fn clear_owner(&mut self, id: usize, ty: &Type, span: Span) -> Result<(), Diagnostic> {
        let empty = if ty.boxed_payload().is_some() || ty.optional_boxed_payload().is_some() {
            "NULL".into()
        } else {
            format!("({}){{0}}", self.types.name(ty, span)?)
        };
        writeln!(self.out, "    v{id} = {empty};").unwrap();
        Ok(())
    }

    fn snapshot(&mut self, expr: &Expr, value: &str) -> Result<String, Diagnostic> {
        let ty = self.types.name(&expr.ty, expr.span)?;
        Ok(self.temp(&ty, Some(value)))
    }

    fn save_address(&mut self, expr: &Expr, place: &str) -> Result<String, Diagnostic> {
        let ty = self.types.name(&expr.ty, expr.span)?;
        let mut root=expr;
        while let E::Field(base,_)|E::Index(base,_)=&root.kind{root=base;}
        let qualifier=if matches!(root.kind,E::Local(id) if self.promoted_tables.contains(&id)){"const "}else{""};
        Ok(self.temp(&format!("{qualifier}{ty} *"), Some(&format!("&({place})"))))
    }

    /// Evaluate only the computations needed to select the place, not its contents.
    fn place(&mut self, expr: &Expr) -> Result<String, Diagnostic> {
        let place = match &expr.kind {
            E::Local(id) => format!("v{id}"),
            E::Static(definition) => plan::static_symbol(definition.id),
            E::Deref(owner) if owner.ty.boxed_payload().is_some() => {
                format!("(*({}))", self.place(owner)?)
            }
            E::Deref(pointer) if thin_pointer(&pointer.ty) => {
                format!("(*({}))", self.value(pointer)?)
            }
            E::Inner(base) => {
                let place = self.place(base)?;
                if base.ty.optional_boxed_payload().is_some() { place } else { format!("({place}).payload") }
            }
            E::Field(base, field) => {
                let name = field_name(&base.ty, *field);
                format!("({}).{name}", self.place(base)?)
            }
            E::Index(base, index) => {
                let storage = self.array_data(base, has_effect(index))?;
                format!("{storage}[{}]", self.value(index)?)
            }
            _ => {
                return Err(unsupported(
                    expr.span,
                    "this value has no supported native address",
                ));
            }
        };
        Ok(place)
    }

    fn array_data(&mut self, array: &Expr, later_effect: bool) -> Result<String, Diagnostic> {
        match &array.ty {
            Type::Inline(..) => {
                let place = self.place(array)?;
                if native_c_array(array) {
                    if later_effect {
                        let Type::Inline(element, _) = &array.ty else {
                            unreachable!()
                        };
                        if matches!(**element, Type::Inline(..)) {
                            return Err(unsupported(
                                array.span,
                                "effectful selection of a nested C array",
                            ));
                        }
                        let ty = self.types.name(element, array.span)?;
                        return Ok(self.temp(&format!("{ty} *"), Some(&place)));
                    }
                    return Ok(place);
                }
                if later_effect {
                    Ok(format!("{}->items", self.save_address(array, &place)?))
                } else {
                    Ok(format!("({place}).items"))
                }
            }
            Type::Ptr { inner, .. } if matches!(inner.as_ref(), Type::Inline(..)) => Ok(format!(
                "({})->items",
                self.ordered_operand(array, later_effect)?
            )),
            Type::Ptr { inner, .. } if matches!(inner.as_ref(), Type::Slice(_)) => Ok(format!(
                "({}).data",
                self.ordered_operand(array, later_effect)?
            )),
            Type::HeapArray(item) | Type::DataArray(item, _) => {
                let place = self.place(array)?;
                let data = format!("({place}).data");
                self.array_pointer(item, &data, later_effect, array.span)
            }
            Type::Ptr { inner, .. }
                if matches!(inner.as_ref(), Type::HeapArray(_) | Type::DataArray(..)) =>
            {
                let item = match inner.as_ref() {
                    Type::HeapArray(item) | Type::DataArray(item, _) => item,
                    _ => unreachable!(),
                };
                let pointer = self.value(array)?;
                let data = format!("({pointer})->data");
                self.array_pointer(item, &data, later_effect, array.span)
            }
            _ => Err(unsupported(
                array.span,
                "access without inline or slice storage",
            )),
        }
    }

    fn array_pointer(
        &mut self,
        item: &Type,
        data: &str,
        snapshot: bool,
        span: Span,
    ) -> Result<String, Diagnostic> {
        if snapshot {
            let ty = self.types.name(item, span)?;
            Ok(self.temp(&format!("{ty} *"), Some(data)))
        } else {
            Ok(data.into())
        }
    }

    /// Shared portable bit-level rounding for scalar values and SIMD lanes.
    fn scalar_float_round(&mut self,op:crate::ir::SimdOp,w:u8,a:&str,dest:&str) {
        use crate::ir::SimdOp;
        let u=format!("uint{w}_t");
        let lane_ty=if w==32 {"float"} else {"double"};
        let sign=if w==32 {"UINT32_C(0x80000000)"} else {"UINT64_C(0x8000000000000000)"};
        let ab=self.temp(&u,None);
        writeln!(self.out,"    memcpy(&{ab},&{a},sizeof({ab}));").unwrap();
        let (mant, bias) = if w == 32 { (23, 127) } else { (52, 1023) };
        let mag = self.temp(&u, Some(&format!("{ab}&~{sign}")));
        let exp = self.temp(&u, Some(&format!("{mag}>>{mant}")));
        let raw = self.temp(&u, Some(&ab));
        let half = format!("(({u}){bias}-1)<<{mant}");
        let one = format!("({u}){bias}<<{mant}");
        let neg = format!("({ab}&{sign})!=0");
        let small = match op {
            SimdOp::FloatFloor => format!("({mag}!=0 && {neg})"),
            SimdOp::FloatCeil => format!("({mag}!=0 && !({neg}))"),
            SimdOp::FloatRound => format!("{mag}>=({half})"),
            SimdOp::FloatRoundTiesEven => format!("{mag}>({half})"),
            _ => "0".into(),
        };
        writeln!(self.out, "    if ({exp}<{bias}) {{ {raw}=({ab}&{sign}) | (({small}) ? ({one}) : 0); }} else if ({exp}<{}) {{", bias+mant).unwrap();
        let unit =
            self.temp(&u, Some(&format!("({u})1<<({}-{})", bias + mant, exp)));
        let rem = self.temp(&u, Some(&format!("{mag}&({unit}-1)")));
        let base = self.temp(&u, Some(&format!("{mag}&~({unit}-1)")));
        let inc = match op {
            SimdOp::FloatFloor => format!("{rem}!=0 && {neg}"),
            SimdOp::FloatCeil => format!("{rem}!=0 && !({neg})"),
            SimdOp::FloatRound => format!("{rem}>=({unit}>>1)"),
            SimdOp::FloatRoundTiesEven => format!(
                "{rem}>({unit}>>1) || ({rem}==({unit}>>1) && ({base}&{unit})!=0)"
            ),
            _ => "0".into(),
        };
        writeln!(
            self.out,
            "    {raw}=({ab}&{sign}) | ({base}+(({inc}) ? {unit}:0)); }}"
        )
        .unwrap();
        if op == SimdOp::FloatFract {
            let trunc = self.temp(&lane_ty, None);
            writeln!(
                self.out,
                "    memcpy(&{trunc},&{raw},sizeof({raw})); {dest}={a}-{trunc};"
            )
            .unwrap();
        } else {
            writeln!(self.out, "    memcpy(&{dest},&{raw},sizeof({raw}));")
                .unwrap();
        }
    }

    /// Emit effects as statements. The returned C expression is side-effect-free
    /// and must be saved before a later effect can change the storage it reads.
    fn value(&mut self, expr: &Expr) -> Result<String, Diagnostic> {
        let value = match &expr.kind {
            E::AssetBytes(bytes) => {
                let ty = self.types.name(&expr.ty, expr.span)?;
                let symbol = plan::asset_symbol(bytes);
                format!("(({ty}){{ (uint8_t *){symbol}, UINT64_C({}) }})", bytes.len())
            }
            E::Text(bytes) if utf8_view(&expr.ty) || crate::ffi::c_str_view(&expr.ty) => {
                let mut literal = String::from("\"");
                for byte in bytes.bytes() {
                    write!(literal, "\\{byte:03o}").unwrap();
                }
                literal.push('"');
                if utf8_view(&expr.ty) {
                    let ty = self.types.name(&expr.ty, expr.span)?;
                    format!(
                        "(({ty}){{ (uint8_t *){literal}, UINT64_C({}) }})",
                        bytes.len()
                    )
                } else {
                    literal
                }
            }
            E::FillArray(count,initializer) => {
                let Type::Option(array)=&expr.ty else{unreachable!()};
                let Type::HeapArray(item)=array.as_ref() else{unreachable!()};
                let len=self.value(count)?;let len=self.snapshot(count,&len)?;
                let item_value=self.value(initializer)?;let item_value=self.snapshot(initializer,&item_value)?;
                let result=self.snapshot(expr,"{0}")?;
                let ty=self.types.name(item,expr.span)?;
                writeln!(self.out,"    if ({len} == 0) {{ {result}.present = true; }}").unwrap();
                if self.allocator != crate::ir::AllocatorMode::Refuse {
                    let limit=if self.slot_layout.is_some(){format!("(UINT64_C({}) / sizeof({ty}))",crate::ir::CUSTOM_SLOT_BYTES)}else{format!("((size_t)PTRDIFF_MAX / sizeof({ty}))")};
                    let alloc=if let crate::ir::AllocatorMode::SlotProvider(provider)=self.allocator {
                        let kind=self.slot_layout.expect("slot layout").array(item,expr.span)?;
                        format!("hue_c_slot_resize(UINT64_C({provider}), UINT64_C({kind}), NULL, 0, {len} * sizeof({ty}), _Alignof({ty}))")
                    }else if self.work.freestanding{return Err(unsupported(expr.span,"firmware array fill requires an allocator provider"));}else{format!("malloc({len} * sizeof({ty}))")};
                    writeln!(self.out,"    else if ({len} <= {limit}) {{ {result}.payload.data = {alloc}; if ({result}.payload.data != NULL) {{ for(size_t i=0;i<{len};++i) {{ {result}.payload.data[i]={item_value}; }} {result}.payload.len={len}; {result}.payload.cap={len}; {result}.present=true; }} }}").unwrap();
                }
                return Ok(result);
            }
            E::CopySlice(source) => {
                let Type::Option(array) = &expr.ty else { unreachable!() };
                let Type::HeapArray(item) = array.as_ref() else { unreachable!() };
                let input = self.value(source)?;
                let input = self.snapshot(source, &input)?;
                let result = self.snapshot(expr, "{0}")?;
                let ty = self.types.name(item, expr.span)?;
                writeln!(self.out,"    if ({input}.len == 0) {{ {result}.present = true; }}").unwrap();
                if self.allocator != crate::ir::AllocatorMode::Refuse {
                    let limit = if self.slot_layout.is_some() { format!("(UINT64_C({}) / sizeof({ty}))",crate::ir::CUSTOM_SLOT_BYTES) } else {format!("((size_t)PTRDIFF_MAX / sizeof({ty}))")};
                    let alloc = if let crate::ir::AllocatorMode::SlotProvider(provider) = self.allocator {
                        let kind=self.slot_layout.expect("slot layout").array(item,expr.span)?;
                        format!("hue_c_slot_resize(UINT64_C({provider}), UINT64_C({kind}), NULL, 0, {input}.len * sizeof({ty}), _Alignof({ty}))")
                    } else if self.work.freestanding {return Err(unsupported(expr.span,"firmware array copy requires an allocator provider"));} else {format!("malloc({input}.len * sizeof({ty}))")};
                    writeln!(self.out,"    else if ({input}.len <= {limit}) {{ {result}.payload.data = {alloc}; if ({result}.payload.data != NULL) {{ memcpy({result}.payload.data, {input}.data, {input}.len * sizeof({ty})); {result}.payload.len = {input}.len; {result}.payload.cap = {input}.len; {result}.present = true; }} }}").unwrap();
                }
                return Ok(result);
            }
            E::OwnedString(op, args) => return self.owned_string(expr, *op, args),
            E::HashMap(op, args) => return self.hash_map(expr, *op, args),
            E::StringFromBytes(input) => {
                let value = self.value(input)?;
                let bytes = self.snapshot(input, &value)?;
                if !std::mem::replace(&mut self.types.has_utf8, true) {
                    utf8::emit_c(&mut self.types.declarations);
                }
                let ty = self.types.name(&expr.ty, expr.span)?;
                format!("(({ty}){{ hue_valid_utf8({bytes}.data, {bytes}.len), {bytes} }})")
            }
            E::Int(bits) if expr.ty == Type::CFloat(32) => {
                let value = f32::from_bits(*bits as u32);
                if !value.is_finite() {
                    return Err(unsupported(expr.span, "non-finite f32 literal"));
                }
                format!("({value:e}f)")
            }
            E::Int(bits) if expr.ty == Type::CFloat(64) => {
                let value = f64::from_bits(*bits as u64);
                if !value.is_finite() {
                    return Err(unsupported(expr.span, "non-finite f64 literal"));
                }
                format!("({value:e})")
            }
            E::Int(n) => {
                let ty = self.types.name(&expr.ty, expr.span)?;
                format!("(({ty})UINT64_C({n}))")
            }
            E::Bool(value) => value.to_string(),
            E::Char(value) => format!("UINT32_C({})", *value as u32),
            E::Unit => "((uint8_t)0)".into(),
            E::HeapArray(values) if values.is_empty() => {
                let name = self.types.name(&expr.ty, expr.span)?;
                format!("({name}){{0}}")
            }
            E::TryPush(array, element) | E::PushWithinCapacity(array, element) => {
                return self.try_push(
                    array,
                    element,
                    matches!(expr.kind, E::PushWithinCapacity(..)),
                );
            }
            E::DataPush {
                array,
                item,
                fallible,
            } => {
                return self.data_push(array, item, *fallible);
            }
            E::DataPop(array) => return self.data_pop(expr, array),
            E::DataRemove(array,index)=>return self.data_remove(expr,array,index),
            E::DataTruncate(array,length)=>{
                let requested=self.value(length)?;let requested=self.snapshot(length,&requested)?;
                let place=self.place(array)?;
                writeln!(self.out,"    if (({place}).len > {requested}) ({place}).len = {requested};").unwrap();
                return Ok("((uint8_t)0)".into());
            },
            E::DataClear(array) => {
                let place=self.place(array)?;
                writeln!(self.out,"    ({place}).len = 0;").unwrap();
                return Ok("((uint8_t)0)".into());
            },
            E::DataCapacity(array) => {
                let capacity = match &array.ty {
                    Type::DataArray(_, capacity) => {
                        let _ = self.place(array)?;
                        *capacity
                    }
                    Type::Ptr { inner, .. } if matches!(inner.as_ref(), Type::DataArray(..)) => {
                        let Type::DataArray(_, capacity) = inner.as_ref() else {
                            unreachable!()
                        };
                        let _ = self.value(array)?;
                        *capacity
                    }
                    _ => {
                        return Err(unsupported(
                            expr.span,
                            "capacity without a data-stack region",
                        ));
                    }
                };
                return Ok(format!("UINT64_C({capacity})"));
            }
            E::Alloc(initializer) if expr.ty.optional_boxed_payload().is_some() => {
                let value = self.value(initializer)?;
                let value = self.snapshot(initializer, &value)?;
                if self.allocator == crate::ir::AllocatorMode::Refuse {
                    if initializer.ty.needs_drop() {
                        self.drop_owned_value(&value, &initializer.ty);
                    } else {
                        writeln!(self.out, "    (void){value};").unwrap();
                    }
                    return Ok("NULL".into());
                }
                let payload = self.types.name(&initializer.ty, expr.span)?;
                let allocation = if let crate::ir::AllocatorMode::SlotProvider(provider) =
                    self.allocator
                {
                    let kind = self
                        .slot_layout
                        .expect("custom pool layout")
                        .payload(&initializer.ty, expr.span)?;
                    format!(
                        "hue_c_slot_alloc(UINT64_C({provider}), UINT64_C({kind}), sizeof({payload}), _Alignof({payload}))"
                    )
                } else if self.work.freestanding {
                    return Err(unsupported(
                        expr.span,
                        "firmware allocation requires a fixed-slot provider or Refuse",
                    ));
                } else {
                    format!("malloc(sizeof({payload}))")
                };
                let pointer = self.temp(&format!("{payload} *"), Some(&allocation));
                writeln!(self.out, "    if ({pointer} != NULL) *{pointer} = {value};").unwrap();
                if initializer.ty.needs_drop() {
                    self.out.push_str("    else {\n");
                    self.drop_owned_value(&value, &initializer.ty);
                    self.out.push_str("    }\n");
                }
                pointer
            }
            E::Local(id) if expr.ty.needs_drop() => {
                let snapshot = self.snapshot(expr, &format!("v{id}"))?;
                self.clear_owner(*id, &expr.ty, expr.span)?;
                snapshot
            }
            E::Field(base, field) if *field != 0
                && base.ty.needs_drop()
                && matches!(&base.ty, Type::Record(record) if record.enum_payloads.is_some()) => {
                // The verifier proved the discriminant and consumed the entire
                // enum. Copy the active payload out of the moved snapshot,
                // never leave an active owner in the original union.
                let name = field_name(&base.ty, *field);
                format!("({}).{name}", self.value(base)?)
            }
            E::Field(base, field) if expr.ty.needs_drop()
                && matches!(base.kind,E::Local(_))
                && matches!(&base.ty, Type::Record(record) if record.enum_payloads.is_none()
                    && record.fields.iter().enumerate().all(|(i,f)| i==*field || f.ty.is_copy())) => {
                let name=field_name(&base.ty,*field);
                format!("({}).{name}",self.value(base)?)
            }
            E::Field(base, field) if base.ty.is_copy() && !native_c_array(expr) => {
                let name = field_name(&base.ty, *field);
                format!("({}).{name}", self.value(base)?)
            }
            E::Local(_) | E::Static(_) | E::Deref(_) | E::Field(..) | E::Index(..) => {
                if matches!(expr.ty, Type::DataArray(..)) {
                    return Err(unsupported(expr.span, "moving a data-stack region"));
                }
                if expr.ty.needs_drop() {
                    return Err(unsupported(
                        expr.span,
                        "a native ownership move needs a named local",
                    ));
                }
                let place = self.place(expr)?;
                if native_c_array(expr) {
                    let ty = self.types.name(&expr.ty, expr.span)?;
                    let temp = self.temp(&ty, None);
                    writeln!(self.out, "    memcpy(&{temp}, &({place}), sizeof({temp}));").unwrap();
                    return Ok(temp);
                }
                return Ok(place);
            }
            E::Borrow { place, .. } if thin_pointer(&expr.ty) => {
                if native_c_array(place) {
                    return Err(unsupported(
                        expr.span,
                        "reference to an inline C array field; take a range view or borrow one element",
                    ));
                }
                format!("&({})", self.place(place)?)
            }
            E::Neg(inner) => {
                if let (&E::Int(value), Type::Int(Int { bits, signed: true })) =
                    (&inner.kind, &expr.ty)
                    && value == 1_u128 << (*bits - 1)
                {
                    return Ok(format!("INT{bits}_MIN"));
                }
                format!("(-({}))", self.value(inner)?)
            }
            E::Not(inner) => format!("(!({}))", self.value(inner)?),
            E::EnumRetype(inner) => {
                let (Type::Record(a),Type::Record(b))=(&inner.ty,&expr.ty) else{return Err(unsupported(expr.span,"enum refinement layout"));};
                if !a.same_enum_representation(b)
                    ||if inner.ty.needs_drop(){!crate::verify::can_transfer_owner(&inner.ty)||!crate::verify::can_transfer_owner(&expr.ty)}
                        else{!inner.ty.is_copy()||!expr.ty.is_copy()}{
                    return Err(unsupported(expr.span,"enum refinement layout"));
                }
                self.types.name(&expr.ty,expr.span)?;
                return self.value(inner);
            }
            E::IntCast(inner) => {
                let ty = self.types.name(&expr.ty, expr.span)?;
                format!("(({ty})({}))", self.value(inner)?)
            }
            E::IntBits(op, left, right) => {
                use crate::ir::IntBitsOp::*;
                let symbol = match op {
                    Shl => "<<",
                    Shr => ">>",
                    And => "&",
                    Or => "|",
                    Xor => "^",
                    WrapAdd => "+",
                    WrapSub => "-",
                    WrapMul => "*",
                };
                let ty = self.types.name(&expr.ty, expr.span)?;
                let left = self.value(left)?;
                let right = self.value(right)?;
                if op.is_wrapping() {
                    // Widen both operands before C integer promotions; unsigned
                    // u64 operations are defined modulo 2^64, then truncate.
                    format!("(({ty})((uint64_t)({left}) {symbol} (uint64_t)({right})))")
                } else {
                    format!("(({ty})(({left}) {symbol} ({right})))")
                }
            }
            E::Simd(op, args) => {
                use crate::ir::SimdOp;
                if let [arg]=args.as_slice()
                    && matches!(expr.ty, Type::CFloat(_) | Type::Bool)
                    && let Type::CFloat(width)=arg.ty
                {
                    let a=self.value(arg)?;
                    let suffix=if width==32 {"f"} else {""};
                    return Ok(match op {
                        SimdOp::FloatTrunc|SimdOp::FloatFloor|SimdOp::FloatCeil|SimdOp::FloatRound|SimdOp::FloatRoundTiesEven|SimdOp::FloatFract=>{
                            let scalar_ty=if width==32 {"float"} else {"double"};
                            let source=self.temp(scalar_ty,Some(&a));
                            let dest=self.temp(scalar_ty,None);
                            self.scalar_float_round(*op,width,&source,&dest);
                            dest
                        }
                        SimdOp::FloatSqrt=>format!("__builtin_sqrt{suffix}({a})"),
                        SimdOp::FloatAbs=>format!("__builtin_fabs{suffix}({a})"),
                        SimdOp::FloatIsNan=>format!("(__builtin_isnan({a}) != 0)"),
                        SimdOp::FloatIsFinite=>format!("(__builtin_isfinite({a}) != 0)"),
                        SimdOp::FloatIsInfinite=>format!("(__builtin_isinf({a}) != 0)"),
                        SimdOp::FloatIsSignNegative=>format!("(__builtin_signbit({a}) != 0)"),
                        SimdOp::FloatIsSignPositive=>format!("(__builtin_signbit({a}) == 0)"),
                        _=>return Err(unsupported(expr.span,"invalid scalar floating operation")),
                    });
                }
                if matches!(
                    op,
                    SimdOp::RotateLanesLeft
                        | SimdOp::RotateLanesRight
                        | SimdOp::ShiftLanesLeft
                        | SimdOp::ShiftLanesRight
                ) {
                    let shift = matches!(op, SimdOp::ShiftLanesLeft | SimdOp::ShiftLanesRight);
                    let left = matches!(op, SimdOp::RotateLanesLeft | SimdOp::ShiftLanesLeft);
                    let (lane, n, mask) = match &expr.ty {
                        Type::Simd(l, n) => (l, *n, false),
                        Type::SimdMask(l, n) => (l, *n, true),
                        _ => return Err(unsupported(expr.span, "invalid SIMD rotation shape")),
                    };
                    let mut values = Vec::new();
                    for arg in args {
                        let v = self.value(arg)?;
                        values.push(self.snapshot(arg, &v)?);
                    }
                    let input = &values[0];
                    let count = &values[1];
                    let ty = self.types.name(&expr.ty, expr.span)?;
                    let dest = self.temp(&ty, None);
                    let rhs = if shift {
                        let fill = if mask {
                            let w = match lane.as_ref() {
                                Type::Int(i) => i.bits,
                                Type::CFloat(b) => *b,
                                _ => return Err(unsupported(expr.span, "invalid mask lane")),
                            };
                            format!("({} ? UINT{w}_MAX : 0)", values[2])
                        } else {
                            values[2].clone()
                        };
                        if left {
                            format!(
                                "({count} < {n} && i < {n}-{count}) ? {input}.items[i+{count}] : {fill}"
                            )
                        } else {
                            format!("(i >= {count}) ? {input}.items[i-{count}] : {fill}")
                        }
                    } else if left {
                        format!("{input}.items[(i+({count}%{n}))%{n}]")
                    } else {
                        format!("{input}.items[(i+{n}-({count}%{n}))%{n}]")
                    };
                    writeln!(
                        self.out,
                        "    for(size_t i=0;i<{n};++i) {dest}.items[i]={rhs};"
                    )
                    .unwrap();
                    return Ok(dest);
                }
                if matches!(
                    op,
                    SimdOp::Swizzle | SimdOp::SwizzleOr | SimdOp::Shuffle | SimdOp::ShuffleOr
                ) {
                    let two = matches!(op, SimdOp::Shuffle | SimdOp::ShuffleOr);
                    let checked = matches!(op, SimdOp::SwizzleOr | SimdOp::ShuffleOr);
                    let mut values = Vec::new();
                    for arg in args {
                        let v = self.value(arg)?;
                        values.push(self.snapshot(arg, &v)?);
                    }
                    let n = match &args[0].ty {
                        Type::Simd(_, n) | Type::SimdMask(_, n) => *n,
                        _ => return Err(unsupported(expr.span, "invalid SIMD permutation shape")),
                    };
                    let count = match &expr.ty {
                        Type::Simd(_, n) | Type::SimdMask(_, n) => *n,
                        _ => return Err(unsupported(expr.span, "invalid SIMD permutation result")),
                    };
                    let idx = format!("{}.items[i]", values[1 + usize::from(two)]);
                    let selected = if two {
                        format!(
                            "({idx} < {n} ? {}.items[{idx}] : {}.items[{idx}-{n}])",
                            values[0], values[1]
                        )
                    } else {
                        format!("{}.items[{idx}]", values[0])
                    };
                    let result = if checked {
                        format!(
                            "({idx} < {} ? {selected} : {}.items[i])",
                            n * (1 + usize::from(two)),
                            values.last().unwrap()
                        )
                    } else {
                        selected
                    };
                    let ty = self.types.name(&expr.ty, expr.span)?;
                    let dest = self.temp(&ty, None);
                    writeln!(
                        self.out,
                        "    for (size_t i=0; i<{count}; ++i) {dest}.items[i] = {result};"
                    )
                    .unwrap();
                    return Ok(dest);
                }
                if matches!(
                    op,
                    SimdOp::LaneExtract
                        | SimdOp::LaneExtractOr
                        | SimdOp::LaneReplace
                        | SimdOp::LaneReplaceChecked
                        | SimdOp::LaneSet
                        | SimdOp::LaneSetChecked
                ) {
                    let writing = matches!(op, SimdOp::LaneSet | SimdOp::LaneSetChecked);
                    let replacing =
                        writing || matches!(op, SimdOp::LaneReplace | SimdOp::LaneReplaceChecked);
                    let checked = matches!(
                        op,
                        SimdOp::LaneExtractOr | SimdOp::LaneReplaceChecked | SimdOp::LaneSetChecked
                    );
                    let vector_ty = if writing {
                        let Type::Ptr { inner, .. } = &args[0].ty else {
                            return Err(unsupported(expr.span, "invalid SIMD lane destination"));
                        };
                        inner.as_ref()
                    } else {
                        &args[0].ty
                    };
                    let (lane, n, masked) = match vector_ty {
                        Type::Simd(lane, n) => (lane, n, false),
                        Type::SimdMask(lane, n) => (lane, n, true),
                        _ => return Err(unsupported(expr.span, "invalid SIMD lane shape")),
                    };
                    let mut v = Vec::new();
                    for arg in args {
                        let v0 = self.value(arg)?;
                        v.push(self.snapshot(arg, &v0)?);
                    }
                    let index = &v[1];
                    let guard = if checked {
                        format!("if ({index}< {n}) ")
                    } else {
                        String::new()
                    };
                    let storage = if writing {
                        format!("{}->items[{index}]", v[0])
                    } else {
                        format!("{}.items[{index}]", v[0])
                    };
                    if replacing {
                        let rhs = if masked {
                            let width = match &**lane {
                                Type::Int(i) => i.bits,
                                Type::CFloat(b) => *b,
                                _ => return Err(unsupported(expr.span, "invalid mask type")),
                            };
                            format!("{} ? UINT{width}_MAX : 0", v[2])
                        } else {
                            v[2].clone()
                        };
                        writeln!(self.out, "    {guard}{storage} = {rhs};").unwrap();
                        return Ok(if writing { "0".into() } else { v[0].clone() });
                    }
                    let access = if masked {
                        format!("({storage} != 0)")
                    } else {
                        storage
                    };
                    let rhs = if checked {
                        format!("({index} < {n}) ? {access} : {}", v[2])
                    } else {
                        access
                    };
                    let ty = self.types.name(&expr.ty, expr.span)?;
                    return Ok(self.temp(&ty, Some(&rhs)));
                }
                if matches!(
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
                ) {
                    let writing = matches!(
                        op,
                        SimdOp::Scatter
                            | SimdOp::ScatterSelect
                            | SimdOp::ScatterProven
                            | SimdOp::ScatterSelectProven
                    );
                    let masked = matches!(
                        op,
                        SimdOp::GatherSelect
                            | SimdOp::ScatterSelect
                            | SimdOp::GatherSelectProven
                            | SimdOp::ScatterSelectProven
                    );
                    let proven = matches!(
                        op,
                        SimdOp::GatherProven
                            | SimdOp::ScatterProven
                            | SimdOp::GatherSelectProven
                            | SimdOp::ScatterSelectProven
                    );
                    let mut v = Vec::new();
                    for arg in args {
                        let value = self.value(arg)?;
                        v.push(self.snapshot(arg, &value)?);
                    }
                    let pos = usize::from(writing);
                    let data = &v[pos];
                    let index_pos = pos + 1 + usize::from(masked);
                    let index = format!("{}.items[i]", v[index_pos]);
                    let cond = if masked && proven {
                        format!("{}.items[i]", v[pos + 1])
                    } else if masked {
                        format!("{index} < {data}.len && {}.items[i]", v[pos + 1])
                    } else {
                        format!("{index} < {data}.len")
                    };
                    let ty = if writing { &args[0].ty } else { &expr.ty };
                    let Type::Simd(_, n) = ty else {
                        return Err(unsupported(expr.span, "invalid indexed SIMD shape"));
                    };
                    if writing {
                        let guard = if proven && !masked {
                            String::new()
                        } else {
                            format!("if ({cond}) ")
                        };
                        writeln!(self.out, "    for (size_t i = 0; i < {n}; ++i) {guard}{data}.data[{index}] = {}.items[i];", v[0]).unwrap();
                        return Ok("0".into());
                    }
                    let ty = self.types.name(ty, expr.span)?;
                    let result = self.temp(&ty, None);
                    let load = format!("{data}.data[{index}]");
                    let fallback = if matches!(
                        op,
                        SimdOp::GatherOr | SimdOp::GatherSelect | SimdOp::GatherSelectProven
                    ) {
                        format!("{}.items[i]", v.last().unwrap())
                    } else {
                        "0".into()
                    };
                    let rhs = if proven && !masked {
                        load
                    } else {
                        format!("({cond}) ? {load} : {fallback}")
                    };
                    writeln!(
                        self.out,
                        "    for (size_t i = 0; i < {n}; ++i) {result}.items[i] = {rhs};"
                    )
                    .unwrap();
                    return Ok(result);
                }
                if matches!(
                    op,
                    SimdOp::LoadOr
                        | SimdOp::LoadOrDefault
                        | SimdOp::LoadSelect
                        | SimdOp::StoreSelect
                        | SimdOp::LoadSelectProven
                        | SimdOp::StoreSelectProven
                ) {
                    let mut values = Vec::new();
                    for arg in args {
                        let value = self.value(arg)?;
                        values.push(self.snapshot(arg, &value)?);
                    }
                    if matches!(op, SimdOp::StoreSelect | SimdOp::StoreSelectProven) {
                        let [source, dest, mask] = values.as_slice() else {
                            return Err(unsupported(expr.span, "invalid checked SIMD store"));
                        };
                        let Type::Simd(_, n) = &args[0].ty else {
                            return Err(unsupported(expr.span, "invalid SIMD shape"));
                        };
                        let bounds = if *op == SimdOp::StoreSelectProven {
                            String::new()
                        } else {
                            format!(" && i < {dest}.len")
                        };
                        writeln!(self.out, "    for (size_t i = 0; i < {n}{bounds}; ++i) if ({mask}.items[i]) {dest}.data[i] = {source}.items[i];").unwrap();
                        return Ok("0".into());
                    }
                    let ty = self.types.name(&expr.ty, expr.span)?;
                    let result = self.temp(&ty, None);
                    let Type::Simd(_, n) = &expr.ty else {
                        return Err(unsupported(expr.span, "invalid SIMD shape"));
                    };
                    let input = &values[0];
                    let (condition, fallback) = match op {
                        SimdOp::LoadOrDefault => (String::new(), "0".to_string()),
                        SimdOp::LoadOr => (String::new(), format!("{}.items[i]", values[1])),
                        _ => (
                            format!(" && {}.items[i]", values[1]),
                            format!("{}.items[i]", values[2]),
                        ),
                    };
                    let guard = if *op == SimdOp::LoadSelectProven {
                        format!("{}.items[i]", values[1])
                    } else {
                        format!("i < {input}.len{condition}")
                    };
                    writeln!(self.out, "    for (size_t i = 0; i < {n}; ++i) {result}.items[i] = ({guard}) ? {input}.data[i] : {fallback};").unwrap();
                    return Ok(result);
                }
                if matches!(op, SimdOp::InterleavePair | SimdOp::DeinterleavePair) {
                    let a = self.value(&args[0])?;
                    let a = self.snapshot(&args[0], &a)?;
                    let b = self.value(&args[1])?;
                    let b = self.snapshot(&args[1], &b)?;
                    let (Type::Simd(_, n) | Type::SimdMask(_, n)) = &args[0].ty else {
                        return Err(unsupported(expr.span, "invalid paired permutation"));
                    };
                    let ty = self.types.name(&expr.ty, expr.span)?;
                    let result = self.temp(&ty, None);
                    for half in 0..2 {
                        for i in 0..*n {
                            let index = if *op == SimdOp::InterleavePair {
                                half * *n + i
                            } else {
                                i * 2 + half
                            };
                            let (which, idx) = if *op == SimdOp::InterleavePair {
                                (index % 2, index / 2)
                            } else {
                                (index / *n, index % *n)
                            };
                            let v = if which == 0 { &a } else { &b };
                            writeln!(self.out,"    memcpy(&{result}.items[{half}].items[{i}],&{v}.items[{idx}],sizeof({v}.items[{idx}]));").unwrap();
                        }
                    }
                    return Ok(result);
                }
                if *op == SimdOp::ExtractRange {
                    let source = self.value(&args[0])?;
                    let source = self.snapshot(&args[0], &source)?;
                    let start = self.value(&args[1])?;
                    let start = self.snapshot(&args[1], &start)?;
                    let ty = self.types.name(&expr.ty, expr.span)?;
                    let result = self.temp(&ty, None);
                    writeln!(
                        self.out,
                        "    memcpy({result}.items,{source}.items+{start},sizeof({result}.items));"
                    )
                    .unwrap();
                    return Ok(result);
                }
                if *op == SimdOp::LaneCount {
                    let value = self.value(&args[0])?;
                    writeln!(self.out, "    (void)({value});").unwrap();
                    let (Type::Simd(_, n) | Type::SimdMask(_, n)) = args[0].ty else {
                        return Err(unsupported(expr.span, "invalid SIMD lane count"));
                    };
                    return Ok(format!("UINT64_C({n})"));
                }
                if *op == SimdOp::BorrowArray {
                    let source = self.value(&args[0])?;
                    return Ok(format!("(&({source})->payload)"));
                }
                if matches!(op,SimdOp::PtrsFromSlice|SimdOp::PtrsFromSliceSelect){
                    let selected=*op==SimdOp::PtrsFromSliceSelect;
                    let base=self.value(&args[0])?;let base=self.snapshot(&args[0],&base)?;
                    let indices=self.value(&args[1])?;let indices=self.snapshot(&args[1],&indices)?;
                    let mask=if selected{let m=self.value(&args[2])?;Some(self.snapshot(&args[2],&m)?)}else{None};
                    let Type::Simd(_,n)=expr.ty else{return Err(unsupported(expr.span,"invalid indexed pointer vector"));};
                    let result=if selected{let f=self.value(&args[3])?;self.snapshot(&args[3],&f)?}else{let ty=self.types.name(&expr.ty,expr.span)?;self.temp(&ty,None)};
                    for i in 0..n{
                        let condition=mask.as_ref().map_or(String::new(),|m|format!("if ({m}.items[{i}]) "));
                        writeln!(self.out,"    {condition}{result}.items[{i}] = {base}.data + {indices}.items[{i}];").unwrap();
                    }
                    return Ok(result);
                }
                if matches!(op,SimdOp::GatherPointers|SimdOp::GatherPointersSelect|SimdOp::ScatterPointers|SimdOp::ScatterPointersSelect) {
                    let writing=matches!(op,SimdOp::ScatterPointers|SimdOp::ScatterPointersSelect);
                    let selected=matches!(op,SimdOp::GatherPointersSelect|SimdOp::ScatterPointersSelect);
                    let vector_ty=if writing {&args[0].ty}else{&expr.ty};
                    let Type::Simd(_,n)=vector_ty else {return Err(unsupported(expr.span,"invalid pointer SIMD"));};
                    let source=if writing{
                        let source=self.value(&args[0])?;
                        Some(self.snapshot(&args[0],&source)?)
                    }else{None};
                    let base=&args[usize::from(writing)];
                    let contiguous=matches!(base.ty,Type::RawPtr{..});
                    let pointers=self.value(base)?;
                    let pointers=self.snapshot(base,&pointers)?;
                    let mask=if selected{
                        let arg=&args[usize::from(writing)+1];
                        let mask=self.value(arg)?;
                        Some(self.snapshot(arg,&mask)?)
                    }else{None};
                    let dest=if let Some(source)=source {source} else if selected{
                        let fallback=self.value(&args[2])?;
                        self.snapshot(&args[2],&fallback)?
                    }else{
                        let ty=self.types.name(vector_ty,expr.span)?;
                        self.temp(&ty,None)
                    };
                    if contiguous && !selected {
                        // Raw array has scalar alignment and no vector padding.
                        if writing{
                            writeln!(self.out,"    memcpy({pointers}->items, {dest}.items, sizeof({dest}.items));").unwrap();
                            return Ok("0".into());
                        }
                        writeln!(self.out,"    memcpy({dest}.items, {pointers}->items, sizeof({dest}.items));").unwrap();
                        return Ok(dest);
                    }
                    for i in 0..*n {
                        let condition=mask.as_ref().map_or(String::new(),|m|format!("if ({m}.items[{i}]) "));
                        let address=if contiguous{format!("&{pointers}->items[{i}]")}else{format!("{pointers}.items[{i}]")};
                        if writing{
                            writeln!(self.out,"    {condition}memcpy({address}, &{dest}.items[{i}], sizeof({dest}.items[{i}]));").unwrap();
                        }else{
                            writeln!(self.out,"    {condition}memcpy(&{dest}.items[{i}], {address}, sizeof({dest}.items[{i}]));").unwrap();
                        }
                    }
                    return Ok(if writing{"0".into()}else{dest});
                }
                if matches!(op, SimdOp::LoadChunkProven | SimdOp::StoreChunkProven | SimdOp::LoadChunkOr | SimdOp::StoreChunkIfPresent) {
                    let writing = matches!(op, SimdOp::StoreChunkProven | SimdOp::StoreChunkIfPresent);
                    let guarded = matches!(op, SimdOp::LoadChunkOr | SimdOp::StoreChunkIfPresent);
                    let vector = if writing {
                        let value = self.value(&args[0])?;
                        Some(self.snapshot(&args[0], &value)?)
                    } else { None };
                    let base = &args[usize::from(writing)];
                    let input = self.value(base)?;
                    let input = self.snapshot(base, &input)?;
                    let index = &args[usize::from(writing)+1];
                    let offset = self.value(index)?;
                    let offset = self.snapshot(index, &offset)?;
                    let Type::Simd(_, n) = (if writing { &args[0].ty } else { &expr.ty }) else {
                        return Err(unsupported(expr.span, "invalid SIMD chunk"));
                    };
                    let condition = if guarded { format!("if ({offset} < {input}.len / {n}) ") } else { String::new() };
                    if let Some(vector) = vector {
                        writeln!(self.out, "    {condition}memcpy({input}.data + {offset} * {n}, {vector}.items, sizeof({vector}.items));").unwrap();
                        return Ok("0".into());
                    }
                    let ty = self.types.name(&expr.ty, expr.span)?;
                    let result = if guarded {
                        let fallback = self.value(&args[2])?;
                        self.snapshot(&args[2], &fallback)?
                    } else { self.temp(&ty, None) };
                    writeln!(self.out, "    {condition}memcpy({result}.items, {input}.data + {offset} * {n}, sizeof({result}.items));").unwrap();
                    return Ok(result);
                }
                if *op == SimdOp::FromSlice {
                    let [source] = args.as_slice() else {
                        return Err(unsupported(expr.span, "invalid SIMD load"));
                    };
                    let input = self.value(source)?;
                    let input = self.snapshot(source, &input)?;
                    let ty = self.types.name(&expr.ty, expr.span)?;
                    let result = self.temp(&ty, None);
                    writeln!(
                        self.out,
                        "    memcpy({result}.items, {input}.data, sizeof({result}.items));"
                    )
                    .unwrap();
                    return Ok(result);
                }
                if *op == SimdOp::CopyToSlice {
                    let [vector, destination] = args.as_slice() else {
                        return Err(unsupported(expr.span, "invalid SIMD store"));
                    };
                    let source = self.value(vector)?;
                    let source = self.snapshot(vector, &source)?;
                    let dest = self.value(destination)?;
                    let dest = self.snapshot(destination, &dest)?;
                    writeln!(
                        self.out,
                        "    memcpy({dest}.data, {source}.items, sizeof({source}.items));"
                    )
                    .unwrap();
                    return Ok("0".into());
                }
                if matches!(
                    op,
                    SimdOp::MaskFromArray
                        | SimdOp::MaskToArray
                        | SimdOp::MaskSplat
                        | SimdOp::MaskFromBitmask
                        | SimdOp::MaskToBitmask
                        | SimdOp::MaskFirstSet
                        | SimdOp::MaskLastSet
                ) {
                    let arg = &args[0];
                    let input = self.value(arg)?;
                    let input = self.snapshot(arg, &input)?;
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
                    let Type::SimdMask(lane, n) = mask_ty else {
                        return Err(unsupported(expr.span, "invalid mask shape"));
                    };
                    let width = match &**lane {
                        Type::CFloat(bits) => *bits,
                        Type::Int(int) => int.bits,
                        _ => return Err(unsupported(expr.span, "invalid mask lane")),
                    };
                    let ty = self.types.name(&expr.ty, expr.span)?;
                    let result = self.temp(
                        &ty,
                        if *op == SimdOp::MaskToBitmask {
                            Some("0")
                        } else {
                            None
                        },
                    );
                    if matches!(op, SimdOp::MaskFirstSet | SimdOp::MaskLastSet) {
                        writeln!(self.out, "    {result}.present=false; {result}.payload=0;")
                            .unwrap();
                        if *op == SimdOp::MaskFirstSet {
                            writeln!(self.out,"    for(size_t i=0;i<{n};++i) if({input}.items[i]) {{ {result}.present=true; {result}.payload=i; break; }}").unwrap();
                        } else {
                            writeln!(self.out,"    for(size_t i={n};i>0;--i) if({input}.items[i-1]) {{ {result}.present=true; {result}.payload=i-1; break; }}").unwrap();
                        }
                    } else if *op == SimdOp::MaskToBitmask {
                        writeln!(self.out,"    for (size_t i = 0; i < {n}; ++i) {result} |= ((uint64_t)({input}.items[i] != 0)) << i;").unwrap();
                    } else {
                        let value = match op {
                            SimdOp::MaskFromArray => {
                                format!("{input}.items[i] ? UINT{width}_MAX : 0")
                            }
                            SimdOp::MaskToArray => format!("{input}.items[i] != 0"),
                            SimdOp::MaskSplat => format!("{input} ? UINT{width}_MAX : 0"),
                            _ => format!("(({input} >> i) & UINT64_C(1)) ? UINT{width}_MAX : 0"),
                        };
                        writeln!(
                            self.out,
                            "    for (size_t i = 0; i < {n}; ++i) {result}.items[i] = {value};"
                        )
                        .unwrap();
                    }
                    return Ok(result);
                }
                if matches!(op,SimdOp::PtrCast|SimdOp::PtrWithAddrUnproven|SimdOp::PtrWrappingOffset{..}){
                    let input=self.value(&args[0])?;let input=self.snapshot(&args[0],&input)?;
                    let Type::Simd(lane,n)=&expr.ty else{return Err(unsupported(expr.span,"invalid pointer vector operation"));};
                    let Type::RawPtr{inner,..}=lane.as_ref() else{return Err(unsupported(expr.span,"invalid pointer vector lane"));};
                    let ty=self.types.name(&expr.ty,expr.span)?;let result=self.temp(&ty,None);
                    let pointer_ty=self.types.name(lane,expr.span)?;
                    let other=if args.len()>1{let v=self.value(&args[1])?;Some(self.snapshot(&args[1],&v)?)}else{None};
                    for i in 0..*n {
                        let value=match op{
                            SimdOp::PtrCast=>format!("({pointer_ty}){input}.items[{i}]"),
                            SimdOp::PtrWithAddrUnproven=>format!("({pointer_ty})(uintptr_t){}.items[{i}]",other.as_ref().unwrap()),
                            SimdOp::PtrWrappingOffset{bytes,subtract}=>{
                                let stride=if *bytes{1}else{crate::layout::value(inner).ok_or_else(||unsupported(expr.span,"unsized pointer offset"))?.size};
                                let op=if *subtract{"-"}else{"+"};
                                format!("({pointer_ty})((uintptr_t){input}.items[{i}] {op} (uintptr_t){}.items[{i}] * UINT64_C({stride}))",other.as_ref().unwrap())
                            }
                            _=>unreachable!(),
                        };
                        writeln!(self.out,"    {result}.items[{i}] = {value};").unwrap();
                    }
                    return Ok(result);
                }
                if matches!(op,SimdOp::PtrAddr|SimdOp::PtrFromAddrUnproven){
                    let input=self.value(&args[0])?;let input=self.snapshot(&args[0],&input)?;
                    let Type::Simd(lane,n)=&expr.ty else{return Err(unsupported(expr.span,"invalid address vector"));};
                    let ty=self.types.name(&expr.ty,expr.span)?;let result=self.temp(&ty,None);
                    let cast=if *op==SimdOp::PtrAddr{"uintptr_t".to_string()}else{self.types.name(lane,expr.span)?};
                    for i in 0..*n{writeln!(self.out,"    {result}.items[{i}] = ({cast})(uintptr_t){input}.items[{i}];").unwrap();}
                    return Ok(result);
                }
                if *op==SimdOp::PtrIsNull {
                    let input=self.value(&args[0])?;
                    let input=self.snapshot(&args[0],&input)?;
                    let Type::SimdMask(_,n)=expr.ty else{return Err(unsupported(expr.span,"invalid pointer mask"));};
                    let ty=self.types.name(&expr.ty,expr.span)?;
                    let result=self.temp(&ty,None);
                    for i in 0..n{writeln!(self.out,"    {result}.items[{i}] = ({input}.items[{i}]==0) ? UINT64_MAX : 0;").unwrap();}
                    return Ok(result);
                }
                if let SimdOp::Compare(op) = op {
                    let [left, right] = args.as_slice() else {
                        return Err(unsupported(expr.span, "invalid SIMD comparison"));
                    };
                    let a = self.value(left)?;
                    let a = self.snapshot(left, &a)?;
                    let b = self.value(right)?;
                    let b = self.snapshot(right, &b)?;
                    let Type::SimdMask(lane, n) = &expr.ty else {
                        return Err(unsupported(expr.span, "invalid SIMD comparison result"));
                    };
                    let width = match &**lane {
                        Type::CFloat(bits) => *bits,
                        Type::Int(int) => int.bits,
                        _ => return Err(unsupported(expr.span, "invalid mask lane")),
                    };
                    let symbol = match op {
                        BinOp::Eq => "==",
                        BinOp::Ne => "!=",
                        BinOp::Lt => "<",
                        BinOp::Le => "<=",
                        BinOp::Gt => ">",
                        BinOp::Ge => ">=",
                        _ => return Err(unsupported(expr.span, "invalid comparison")),
                    };
                    let ty = self.types.name(&expr.ty, expr.span)?;
                    let result = self.temp(&ty, None);
                    let raw=matches!(&left.ty,Type::Simd(l,_) if matches!(l.as_ref(),Type::RawPtr{..}));
                    let cast=if raw{"(uintptr_t)"}else{""};
                    for i in 0..*n {
                        writeln!(self.out,"    {result}.items[{i}] = ({cast}{a}.items[{i}] {symbol} {cast}{b}.items[{i}]) ? UINT{width}_MAX : 0;").unwrap();
                    }
                    return Ok(result);
                }
                if matches!(
                    op,
                    SimdOp::MaskAny
                        | SimdOp::MaskAll
                        | SimdOp::MaskNot
                        | SimdOp::MaskAnd
                        | SimdOp::MaskOr
                        | SimdOp::MaskXor
                        | SimdOp::MaskClamp
                        | SimdOp::MaskClampOr
                        | SimdOp::MaskSelect
                ) {
                    let mut values = Vec::with_capacity(args.len());
                    for arg in args {
                        let input = self.value(arg)?;
                        values.push(self.snapshot(arg, &input)?);
                    }
                    let Type::SimdMask(lane, n) = &args[0].ty else {
                        return Err(unsupported(expr.span, "invalid mask input"));
                    };
                    let width = match &**lane {
                        Type::CFloat(bits) => *bits,
                        Type::Int(int) => int.bits,
                        _ => return Err(unsupported(expr.span, "invalid mask lane")),
                    };
                    let mask = &values[0];
                    if matches!(op, SimdOp::MaskAny | SimdOp::MaskAll) {
                        let delimiter = if *op == SimdOp::MaskAny {
                            " || "
                        } else {
                            " && "
                        };
                        let parts = (0..*n)
                            .map(|i| format!("({mask}.items[{i}] != 0)"))
                            .collect::<Vec<_>>();
                        return Ok(self.temp("bool", Some(&parts.join(delimiter))));
                    }
                    let ty = self.types.name(&expr.ty, expr.span)?;
                    let result = self.temp(&ty, None);
                    for i in 0..*n {
                        let value = match op {
                            SimdOp::MaskNot => {
                                format!("({mask}.items[{i}] != 0 ? 0 : UINT{width}_MAX)")
                            }
                            SimdOp::MaskAnd => {
                                format!("{mask}.items[{i}] & {}.items[{i}]", values[1])
                            }
                            SimdOp::MaskOr => {
                                format!("{mask}.items[{i}] | {}.items[{i}]", values[1])
                            }
                            SimdOp::MaskXor => {
                                format!("{mask}.items[{i}] ^ {}.items[{i}]", values[1])
                            }
                            SimdOp::MaskClamp | SimdOp::MaskClampOr => {
                                let lo=format!("{}.items[{i}]",values[1]);
                                let hi=format!("{}.items[{i}]",values[2]);
                                let ordered=format!("(({mask}.items[{i}] | {lo}) & {hi})");
                                if *op==SimdOp::MaskClampOr{
                                    format!("(({lo} != 0 && {hi} == 0) ? {}.items[{i}] : {ordered})",values[3])
                                }else{ordered}
                            }
                            SimdOp::MaskSelect => format!(
                                "{mask}.items[{i}] != 0 ? {}.items[{i}] : {}.items[{i}]",
                                values[1], values[2]
                            ),
                            _ => return Err(unsupported(expr.span, "invalid mask operation")),
                        };
                        writeln!(self.out, "    {result}.items[{i}] = {value};").unwrap();
                    }
                    return Ok(result);
                }
                if matches!(
                    op,
                    SimdOp::ProvenDiv
                        | SimdOp::ProvenRem
                        | SimdOp::DivOr
                        | SimdOp::RemOr
                        | SimdOp::IntClamp
                        | SimdOp::AddOr
                        | SimdOp::SubOr
                        | SimdOp::MulOr
                        | SimdOp::ClampOr
                ) {
                    let Type::Simd(lane, n) = &expr.ty else {
                        return Err(unsupported(expr.span, "invalid SIMD arithmetic shape"));
                    };
                    let Type::Int(int) = lane.as_ref() else {
                        return Err(unsupported(expr.span, "expected integer lanes"));
                    };
                    let mut values = Vec::new();
                    for arg in args {
                        let v = self.value(arg)?;
                        values.push(self.snapshot(arg, &v)?);
                    }
                    let ty = self.types.name(&expr.ty, expr.span)?;
                    let result = self.temp(&ty, None);
                    for i in 0..*n {
                        let a = format!("{}.items[{i}]", values[0]);
                        let b = format!("{}.items[{i}]", values[1]);
                        let rhs = if matches!(op, SimdOp::AddOr | SimdOp::SubOr | SimdOp::MulOr) {
                            let min = if int.signed {
                                format!("INT{}_MIN", int.bits)
                            } else {
                                "0".into()
                            };
                            let max = if int.signed {
                                format!("INT{}_MAX", int.bits)
                            } else {
                                format!("UINT{}_MAX", int.bits)
                            };
                            let fallback = format!("{}.items[{i}]", values[2]);
                            let (bad, symbol) = match (int.signed, op) {
                                (true, SimdOp::AddOr) => (
                                    format!("({b}>0 && {a}>{max}-{b}) || ({b}<0 && {a}<{min}-{b})"),
                                    "+",
                                ),
                                (true, SimdOp::SubOr) => (
                                    format!("({b}>0 && {a}<{min}+{b}) || ({b}<0 && {a}>{max}+{b})"),
                                    "-",
                                ),
                                (true, SimdOp::MulOr) => (
                                    format!(
                                        "({a}>0 ? ({b}>0 ? {a}>{max}/{b} : {b}<{min}/{a}) : ({a}<0 ? ({b}>0 ? {a}<{min}/{b} : ({b}<0 && {a}<{max}/{b})) : 0))"
                                    ),
                                    "*",
                                ),
                                (false, SimdOp::AddOr) => (format!("{a}>{max}-{b}"), "+"),
                                (false, SimdOp::SubOr) => (format!("{a}<{b}"), "-"),
                                _ => (format!("{b}!=0 && {a}>{max}/{b}"), "*"),
                            };
                            format!("(({bad}) ? {fallback} : ({a}{symbol}{b}))")
                        } else if matches!(op, SimdOp::IntClamp | SimdOp::ClampOr) {
                            let c = format!("{}.items[{i}]", values[2]);
                            let q = format!("({a}<{b}?{b}:({a}>{c}?{c}:{a}))");
                            if *op == SimdOp::ClampOr {
                                format!("({b}>{c}?{}.items[{i}]:{q})", values[3])
                            } else {
                                q
                            }
                        } else {
                            let symbol = if matches!(op, SimdOp::ProvenDiv | SimdOp::DivOr) {
                                "/"
                            } else {
                                "%"
                            };
                            let q = format!("({a}{symbol}{b})");
                            if matches!(op, SimdOp::DivOr | SimdOp::RemOr) {
                                let mut bad = format!("{b}==0");
                                if int.signed {
                                    bad += &format!(" || ({a}==INT{}_MIN && {b}==-1)", int.bits);
                                }
                                format!("(({bad}) ? {}.items[{i}] : {q})", values[2])
                            } else {
                                q
                            }
                        };
                        writeln!(self.out, "    {result}.items[{i}]={rhs};").unwrap();
                    }
                    return Ok(result);
                }
                if let SimdOp::ByteReshape{encode,order}=*op {
                    use crate::ir::SimdByteOrder;
                    let arg=&args[0];let v=self.value(arg)?;let input=self.snapshot(arg,&v)?;
                    let (Type::Simd(src,n)|Type::Inline(src,n))=&arg.ty else{return Err(unsupported(expr.span,"byte conversion source"));};
                    let (Type::Simd(dst,m)|Type::Inline(dst,m))=&expr.ty else{return Err(unsupported(expr.span,"byte conversion result"));};
                    let (numeric,lanes)=if encode{(src,*n)}else{(dst,*m)};
                    let width=match numeric.as_ref(){Type::Int(i)=>usize::from(i.bits/8),Type::CFloat(w)=>usize::from(*w/8),_=>return Err(unsupported(expr.span,"byte conversion numeric lane"))};
                    let output_type=self.types.name(&expr.ty,expr.span)?;let dest=self.temp(&output_type,None);
                    if order==SimdByteOrder::Native {
                        writeln!(self.out,"    memcpy({dest}.items,{input}.items,{});",lanes*width).unwrap();
                    }else{
                        let ty=format!("uint{}_t",width*8);
                        for lane in 0..lanes {
                            if encode {
                                let raw=self.temp(&ty,None);
                                writeln!(self.out,"    memcpy(&{raw},&{input}.items[{lane}],sizeof({raw}));").unwrap();
                                for j in 0..width{let shift=if order==SimdByteOrder::Big{(width-1-j)*8}else{j*8};let index=lane*width+j;writeln!(self.out,"    {dest}.items[{index}]=(uint8_t)({raw}>>{shift});").unwrap();}
                            }else{
                                let parts=(0..width).map(|j|{let shift=if order==SimdByteOrder::Big{(width-1-j)*8}else{j*8};format!("((uint64_t){input}.items[{}]<<{shift})",lane*width+j)}).collect::<Vec<_>>().join(" | ");
                                let raw=self.temp(&ty,Some(&format!("({ty})({parts})")));
                                writeln!(self.out,"    memcpy(&{dest}.items[{lane}],&{raw},sizeof({raw}));").unwrap();
                            }
                        }
                    }
                    return Ok(dest);
                }
                if matches!(
                    op,
                    SimdOp::NumericCast
                        | SimdOp::ProvenCast
                        | SimdOp::FloatToIntProven
                        | SimdOp::ToBits
                        | SimdOp::FromBits
                        | SimdOp::MaskCast
                        | SimdOp::MaskToSimd
                        | SimdOp::MaskFromSimd
                        | SimdOp::MaskFromNonzero
                ) {
                    let arg = &args[0];
                    let v = self.value(arg)?;
                    let input = self.snapshot(arg, &v)?;
                    let (source, n) = match &arg.ty {
                        Type::Simd(l, n) | Type::SimdMask(l, n) => (l, *n),
                        _ => return Err(unsupported(expr.span, "invalid cast input")),
                    };
                    let target = match &expr.ty {
                        Type::Simd(l, _) | Type::SimdMask(l, _) => l,
                        _ => return Err(unsupported(expr.span, "invalid cast output")),
                    };
                    let ty = self.types.name(&expr.ty, expr.span)?;
                    let dest = self.temp(&ty, None);
                    let target_lane = self.types.name(target, expr.span)?;
                    for i in 0..n {
                        let v = format!("{input}.items[{i}]");
                        match op {
                            SimdOp::ToBits
                            | SimdOp::FromBits
                            | SimdOp::MaskToSimd
                            | SimdOp::MaskFromSimd => {
                                writeln!(
                                    self.out,
                                    "    memcpy(&{dest}.items[{i}],&{v},sizeof({v}));"
                                )
                                .unwrap();
                            }
                            SimdOp::MaskCast | SimdOp::MaskFromNonzero => {
                                let w = match target.as_ref() {
                                    Type::Int(i) => i.bits,
                                    Type::CFloat(w) => *w,
                                    _ => return Err(unsupported(expr.span, "invalid mask lane")),
                                };
                                writeln!(
                                    self.out,
                                    "    {dest}.items[{i}] = {v} ? UINT{w}_MAX : 0;"
                                )
                                .unwrap();
                            }
                            _ => match (source.as_ref(), target.as_ref()) {
                                (Type::Int(_), Type::Int(t)) => {
                                    let u = format!("uint{}_t", t.bits);
                                    let bits = self.temp(&u, Some(&format!("({u}){v}")));
                                    writeln!(
                                        self.out,
                                        "    memcpy(&{dest}.items[{i}],&{bits},sizeof({bits}));"
                                    )
                                    .unwrap();
                                }
                                (Type::CFloat(_), Type::Int(_))
                                    if *op == SimdOp::FloatToIntProven =>
                                {
                                    writeln!(self.out, "    {dest}.items[{i}]=({target_lane}){v};")
                                        .unwrap();
                                }
                                (Type::CFloat(_), Type::Int(t)) => {
                                    let limit = t.bits - u8::from(t.signed);
                                    let min = if t.signed {
                                        format!("INT{}_MIN", t.bits)
                                    } else {
                                        "0".into()
                                    };
                                    let max = if t.signed {
                                        format!("INT{}_MAX", t.bits)
                                    } else {
                                        format!("UINT{}_MAX", t.bits)
                                    };
                                    let lower = if t.signed {
                                        format!("-0x1p{limit}")
                                    } else {
                                        "0.0".into()
                                    };
                                    // Exact powers of two avoid rounding INT_MAX up to
                                    // the first unrepresentable floating point value.
                                    writeln!(self.out,"    {dest}.items[{i}]=({v}!={v}) ? 0 : ({v}<={lower} ? {min} : ({v}>=0x1p{limit} ? {max} : ({target_lane}){v}));").unwrap();
                                }
                                _ => {
                                    writeln!(self.out, "    {dest}.items[{i}]=({target_lane}){v};")
                                        .unwrap();
                                }
                            },
                        }
                    }
                    return Ok(dest);
                }
                if op.is_float_op() {
                    let Type::Simd(l, n) = &args[0].ty else {
                        return Err(unsupported(expr.span, "invalid float SIMD input"));
                    };
                    let Type::CFloat(w) = l.as_ref() else {
                        return Err(unsupported(expr.span, "invalid float lanes"));
                    };
                    let mut inputs = Vec::new();
                    for arg in args {
                        let v = self.value(arg)?;
                        inputs.push(self.snapshot(arg, &v)?);
                    }
                    let ty = self.types.name(&expr.ty, expr.span)?;
                    let lane_ty = self.types.name(l, expr.span)?;
                    let u = format!("uint{w}_t");
                    let sign = if *w == 32 {
                        "UINT32_C(0x80000000)"
                    } else {
                        "UINT64_C(0x8000000000000000)"
                    };
                    let exponent = if *w == 32 {
                        "UINT32_C(0x7f800000)"
                    } else {
                        "UINT64_C(0x7ff0000000000000)"
                    };
                    let fraction = if *w == 32 {
                        "UINT32_C(0x007fffff)"
                    } else {
                        "UINT64_C(0x000fffffffffffff)"
                    };
                    let reduce = op.is_float_reduce();
                    let result = if reduce {
                        self.temp(&ty, Some(&format!("{}.items[0]", inputs[0])))
                    } else {
                        self.temp(&ty, None)
                    };
                    for i in if reduce { 1 } else { 0 }..*n {
                        let a = if reduce {
                            result.clone()
                        } else {
                            format!("{}.items[{i}]", inputs[0])
                        };
                        let b = if reduce {
                            format!("{}.items[{i}]", inputs[0])
                        } else {
                            inputs
                                .get(1)
                                .map(|v| format!("{v}.items[{i}]"))
                                .unwrap_or_default()
                        };
                        let dest = if reduce {
                            result.clone()
                        } else {
                            format!("{result}.items[{i}]")
                        };
                        if matches!(
                            op,
                            SimdOp::FloatReduceSum
                                | SimdOp::FloatReduceProduct
                                | SimdOp::FloatRecip
                                | SimdOp::FloatSqrt
                                | SimdOp::FloatToDegrees
                                | SimdOp::FloatToRadians
                        ) {
                            let rhs = match op {
                                SimdOp::FloatReduceSum => format!("{a}+{b}"),
                                SimdOp::FloatReduceProduct => format!("{a}*{b}"),
                                SimdOp::FloatSqrt => {
                                    if *w == 32 {
                                        format!("__builtin_sqrtf({a})")
                                    } else {
                                        format!("__builtin_sqrt({a})")
                                    }
                                }
                                SimdOp::FloatToDegrees => {
                                    format!("{a}*({lane_ty})57.295779513082320876798154814105")
                                }
                                SimdOp::FloatToRadians => {
                                    format!("{a}*({lane_ty})0.017453292519943295769236907684886")
                                }
                                _ => format!("({lane_ty})1.0/{a}"),
                            };
                            writeln!(self.out, "    {dest}={rhs};").unwrap();
                            continue;
                        }
                        if matches!(op, SimdOp::FloatClamp | SimdOp::FloatClampOr) {
                            let hi = format!("{}.items[{i}]", inputs[2]);
                            let clamp = format!("({a}<{b} ? {b} : ({a}>{hi} ? {hi} : {a}))");
                            let rhs = if *op == SimdOp::FloatClampOr {
                                format!("({b}<={hi} ? {clamp} : {}.items[{i}])", inputs[3])
                            } else {
                                clamp
                            };
                            writeln!(self.out, "    {dest}={rhs};").unwrap();
                            continue;
                        }
                        if let Some(symbol) = op.math_symbol(*w as u8) {
                            let rhs = match op {
                                SimdOp::FloatMulAdd => {
                                    format!("__builtin_{symbol}({a},{b},{}.items[{i}])", inputs[2])
                                }
                                SimdOp::FloatLog => {
                                    format!("(__builtin_{symbol}({a})/__builtin_{symbol}({b}))")
                                }
                                _ => format!("__builtin_{symbol}({a})"),
                            };
                            writeln!(self.out, "    {dest}={rhs};").unwrap();
                            continue;
                        }
                        if matches!(op,SimdOp::FloatTrunc|SimdOp::FloatFloor|SimdOp::FloatCeil|SimdOp::FloatRound|SimdOp::FloatRoundTiesEven|SimdOp::FloatFract) {
                            self.scalar_float_round(*op,*w,&a,&dest);
                            continue;
                        }
                        let ab = self.temp(&u, None);
                        writeln!(self.out, "    memcpy(&{ab},&{a},sizeof({ab}));").unwrap();
                        if op.is_float_class() {
                            let mag = format!("({ab}&~{sign})");
                            let exp = format!("({ab}&{exponent})");
                            let frac = format!("({ab}&{fraction})");
                            let condition = match op {
                                SimdOp::FloatIsNan => format!("{exp}=={exponent} && {frac}!=0"),
                                SimdOp::FloatIsFinite => format!("{exp}!={exponent}"),
                                SimdOp::FloatIsInfinite => format!("{mag}=={exponent}"),
                                SimdOp::FloatIsSignPositive => format!("({ab}&{sign})==0"),
                                SimdOp::FloatIsSignNegative => format!("({ab}&{sign})!=0"),
                                SimdOp::FloatIsNormal => format!("{exp}!=0 && {exp}!={exponent}"),
                                SimdOp::FloatIsSubnormal => format!("{exp}==0 && {frac}!=0"),
                                _ => format!("{mag}==0"),
                            };
                            writeln!(self.out, "    {dest}=({condition}) ? UINT{w}_MAX : 0;")
                                .unwrap();
                            continue;
                        }
                        let bits = match op {
                            SimdOp::FloatAbs => format!("{ab}&~{sign}"),
                            SimdOp::FloatNeg => format!("{ab}^{sign}"),
                            SimdOp::FloatSignum => {
                                let one = if *w == 32 {
                                    "UINT32_C(0x3f800000)"
                                } else {
                                    "UINT64_C(0x3ff0000000000000)"
                                };
                                format!("(({ab}&~{sign})>{exponent} ? {ab} : ({ab}&{sign})|{one})")
                            }
                            _ => {
                                let bb = self.temp(&u, None);
                                writeln!(self.out, "    memcpy(&{bb},&{b},sizeof({bb}));").unwrap();
                                if *op == SimdOp::FloatCopySign {
                                    format!("({ab}&~{sign})|({bb}&{sign})")
                                } else {
                                    let min =
                                        matches!(op, SimdOp::FloatMin | SimdOp::FloatReduceMin);
                                    let cmp = if min { "<" } else { ">" };
                                    let tie = if min { "|" } else { "&" };
                                    format!(
                                        "(({ab}&~{sign})>{exponent} ? {bb} : (({bb}&~{sign})>{exponent} ? {ab} : ({a}=={b} ? ({ab}{tie}{bb}) : ({a}{cmp}{b} ? {ab} : {bb}))))"
                                    )
                                }
                            }
                        };
                        let raw = self.temp(&u, Some(&bits));
                        writeln!(self.out, "    memcpy(&{dest},&{raw},sizeof({raw}));").unwrap();
                    }
                    return Ok(result);
                }
                if op.is_bit_transform() || op.is_reduce_integer() {
                    let arg = &args[0];
                    let Type::Simd(lane, n) = &arg.ty else {
                        return Err(unsupported(expr.span, "invalid integer SIMD input"));
                    };
                    let Type::Int(int) = lane.as_ref() else {
                        return Err(unsupported(expr.span, "integer SIMD required"));
                    };
                    let value = self.value(arg)?;
                    let input = self.snapshot(arg, &value)?;
                    let w = int.bits;
                    let unsigned = format!("uint{w}_t");
                    let ty = self.types.name(&expr.ty, expr.span)?;
                    if op.is_reduce_integer() {
                        if matches!(op, SimdOp::ReduceMin | SimdOp::ReduceMax) {
                            let acc = self.temp(&ty, Some(&format!("{input}.items[0]")));
                            let cmp = if *op == SimdOp::ReduceMin { "<" } else { ">" };
                            writeln!(self.out,"    for(size_t i=1;i<{n};++i) if({input}.items[i]{cmp}{acc}) {acc}={input}.items[i];").unwrap();
                            return Ok(acc);
                        }
                        let acc = self.temp(
                            "uint64_t",
                            Some(&format!("(uint64_t)({unsigned}){input}.items[0]")),
                        );
                        let symbol = match op {
                            SimdOp::ReduceSum => "+",
                            SimdOp::ReduceProduct => "*",
                            SimdOp::ReduceAnd => "&",
                            SimdOp::ReduceOr => "|",
                            _ => "^",
                        };
                        writeln!(self.out,"    for(size_t i=1;i<{n};++i) {acc} {symbol}= (uint64_t)({unsigned}){input}.items[i];").unwrap();
                        let bits = self.temp(&unsigned, Some(&format!("({unsigned}){acc}")));
                        let result = self.temp(&ty, None);
                        writeln!(self.out, "    memcpy(&{result},&{bits},sizeof({bits}));")
                            .unwrap();
                        return Ok(result);
                    }
                    let result = self.temp(&ty, None);
                    for i in 0..*n {
                        let bits = self.temp(
                            "uint64_t",
                            Some(&format!("(uint64_t)({unsigned}){input}.items[{i}]")),
                        );
                        if matches!(op, SimdOp::LeadingOnes | SimdOp::TrailingOnes) {
                            writeln!(self.out, "    {bits}=(uint64_t)({unsigned})~{bits};")
                                .unwrap();
                        }
                        let count = self.temp("uint64_t", Some("0"));
                        match op {
                            SimdOp::CountOnes | SimdOp::CountZeros => {
                                writeln!(
                                    self.out,
                                    "    while({bits}){{ {count}++; {bits} &= {bits}-1; }}"
                                )
                                .unwrap();
                                if *op == SimdOp::CountZeros {
                                    writeln!(self.out, "    {count}={w}-{count};").unwrap();
                                }
                            }
                            SimdOp::LeadingZeros | SimdOp::LeadingOnes => {
                                writeln!(self.out,"    while({count} < {w} && (({bits} >> ({w}-1-{count})) & 1)==0) ++{count};").unwrap();
                            }
                            SimdOp::TrailingZeros | SimdOp::TrailingOnes => {
                                writeln!(self.out,"    while({count} < {w} && (({bits} >> {count}) & 1)==0) ++{count};").unwrap();
                            }
                            SimdOp::ReverseBits => {
                                writeln!(self.out,"    for(size_t j=0;j<{w};++j){{ {count}=({count}<<1)|({bits}&1); {bits}>>=1; }}").unwrap();
                            }
                            SimdOp::SwapBytes => {
                                writeln!(self.out,"    for(size_t j=0;j<{};++j){{ {count}=({count}<<8)|({bits}&255); {bits}>>=8; }}",w/8).unwrap();
                            }
                            _ => unreachable!(),
                        }
                        if op.is_bit_count() {
                            writeln!(self.out, "    {result}.items[{i}]=(uint32_t){count};")
                                .unwrap();
                        } else {
                            let raw = self.temp(&unsigned, Some(&format!("({unsigned}){count}")));
                            writeln!(
                                self.out,
                                "    memcpy(&{result}.items[{i}],&{raw},sizeof({raw}));"
                            )
                            .unwrap();
                        }
                    }
                    return Ok(result);
                }
                if op.is_extended_integer() {
                    let Type::Simd(lane, n) = &args[0].ty else {
                        return Err(unsupported(expr.span, "invalid integer SIMD shape"));
                    };
                    let Type::Int(int) = lane.as_ref() else {
                        return Err(unsupported(expr.span, "invalid integer lane"));
                    };
                    let mut values = Vec::new();
                    for arg in args {
                        let value = self.value(arg)?;
                        values.push(self.snapshot(arg, &value)?);
                    }
                    let ty = self.types.name(&expr.ty, expr.span)?;
                    let dest = self.temp(&ty, None);
                    let w = int.bits;
                    let unsigned = format!("uint{w}_t");
                    let amin = if int.signed {
                        format!("INT{w}_MIN")
                    } else {
                        "0".into()
                    };
                    let amax = if int.signed {
                        format!("INT{w}_MAX")
                    } else {
                        format!("UINT{w}_MAX")
                    };
                    for i in 0..*n {
                        let a = format!("{}.items[{i}]", values[0]);
                        let b = values
                            .get(1)
                            .map(|v| format!("{v}.items[{i}]"))
                            .unwrap_or_default();
                        let u = format!("((uint64_t)({unsigned}){a})");
                        let k = format!("((uint64_t)({unsigned}){b} & {})", w - 1);
                        let bits = match op {
                            SimdOp::BitNot => format!("~{u}"),
                            SimdOp::WrappingNeg => format!("UINT64_C(0)-{u}"),
                            SimdOp::WrappingAbs => format!("({a}<0 ? UINT64_C(0)-{u} : {u})"),
                            SimdOp::IntAbsDiff => {
                                let bv = format!("((uint64_t)({unsigned}){b})");
                                format!("({a}<{b} ? {bv}-{u} : {u}-{bv})")
                            }
                            SimdOp::IntSignum => format!("({a}<0 ? UINT64_MAX : ({a}>0 ? 1:0))"),
                            SimdOp::SaturatingNeg => {
                                format!("({a}=={amin} ? (uint64_t){amax} : UINT64_C(0)-{u})")
                            }
                            SimdOp::SaturatingAbs => format!(
                                "({a}=={amin} ? (uint64_t){amax} : ({a}<0 ? UINT64_C(0)-{u} : {u}))"
                            ),
                            SimdOp::SaturatingAdd if int.signed => format!(
                                "({b}>0 && {a}>{amax}-{b} ? {amax} : ({b}<0 && {a}<{amin}-{b} ? {amin} : {a}+{b}))"
                            ),
                            SimdOp::SaturatingSub if int.signed => format!(
                                "({b}>0 && {a}<{amin}+{b} ? {amin} : ({b}<0 && {a}>{amax}+{b} ? {amax} : {a}-{b}))"
                            ),
                            SimdOp::SaturatingAdd => format!("({a}>{amax}-{b} ? {amax} : {a}+{b})"),
                            SimdOp::SaturatingSub => format!("({a}<{b} ? 0 : {a}-{b})"),
                            SimdOp::IntMin => format!("({a}<{b} ? {a} : {b})"),
                            SimdOp::IntMax => format!("({a}>{b} ? {a} : {b})"),
                            SimdOp::WrappingShl => format!("({u}<<{k})"),
                            SimdOp::WrappingShr if int.signed => format!(
                                "(({u}>>{k}) | (({a}<0 && {k}!=0) ? (UINT64_MAX << ({w}-{k})) : UINT64_C(0)))"
                            ),
                            SimdOp::WrappingShr => format!("({u}>>{k})"),
                            SimdOp::BitRotateLeft => {
                                format!("(({u}<<{k}) | ({u}>>(({w}-{k}) & {})))", w - 1)
                            }
                            SimdOp::BitRotateRight => {
                                format!("(({u}>>{k}) | ({u}<<(({w}-{k}) & {})))", w - 1)
                            }
                            _ => return Err(unsupported(expr.span, "invalid extended integer op")),
                        };
                        let bits = self.temp(&unsigned, Some(&format!("({unsigned})({bits})")));
                        writeln!(
                            self.out,
                            "    memcpy(&{dest}.items[{i}], &{bits},sizeof({bits}));"
                        )
                        .unwrap();
                    }
                    return Ok(dest);
                }
                if op.is_integer_binary() {
                    let [lhs, rhs] = args.as_slice() else {
                        return Err(unsupported(expr.span, "invalid integer SIMD arity"));
                    };
                    let lhs_value = self.value(lhs)?;
                    let lhs = self.snapshot(lhs, &lhs_value)?;
                    let rhs_value = self.value(rhs)?;
                    let rhs = self.snapshot(rhs, &rhs_value)?;
                    let Type::Simd(lane, n) = &expr.ty else {
                        return Err(unsupported(expr.span, "invalid SIMD shape"));
                    };
                    let Type::Int(int) = &**lane else {
                        return Err(unsupported(
                            expr.span,
                            "integer SIMD requires integer lanes",
                        ));
                    };
                    let ty = self.types.name(&expr.ty, expr.span)?;
                    let result = self.temp(&ty, None);
                    let symbol = match op {
                        SimdOp::WrappingAdd | SimdOp::ProvenAdd => "+",
                        SimdOp::WrappingSub | SimdOp::ProvenSub => "-",
                        SimdOp::WrappingMul | SimdOp::ProvenMul => "*",
                        SimdOp::BitAnd => "&",
                        SimdOp::BitOr => "|",
                        SimdOp::BitXor => "^",
                        _ => return Err(unsupported(expr.span, "invalid integer SIMD operator")),
                    };
                    // Unsigned 64-bit arithmetic prevents C signed overflow and
                    // integer promotion from changing the lane modulo semantics.
                    let unsigned = format!("uint{}_t", int.bits);
                    for i in 0..*n {
                        let bits = self.temp(&unsigned, Some(&format!("({unsigned})((uint64_t){lhs}.items[{i}] {symbol} (uint64_t){rhs}.items[{i}])")));
                        writeln!(
                            self.out,
                            "    memcpy(&{result}.items[{i}], &{bits}, sizeof({bits}));"
                        )
                        .unwrap();
                    }
                    return Ok(result);
                }
                let [arg] = args.as_slice() else {
                    return Err(unsupported(expr.span, "invalid SIMD arity"));
                };
                let input = self.value(arg)?;
                let input = self.snapshot(arg, &input)?;
                let (Type::Simd(_, n) | Type::Inline(_, n)) = &expr.ty else {
                    return Err(unsupported(expr.span, "invalid SIMD conversion"));
                };
                let ty = self.types.name(&expr.ty, expr.span)?;
                let result = self.temp(&ty, None);
                for i in 0..*n {
                    let lane = if *op == SimdOp::Splat {
                        input.clone()
                    } else {
                        format!("{input}.items[{i}]")
                    };
                    writeln!(self.out, "    {result}.items[{i}] = {lane};").unwrap();
                }
                return Ok(result);
            }
            E::Binary(op, left, right) => return self.binary(expr, *op, left, right),
            E::RawIsNull(pointer) => format!("({} == NULL)", self.value(pointer)?),
            E::RawToRef { pointer, .. } => {
                let value = self.value(pointer)?;
                if matches!(pointer.ty, Type::RawPtr { mutable: false, .. }) {
                    // Hue enforces read permission in the verifier. The native
                    // reference type uses its uniform representation here.
                    let ty = self.types.name(&expr.ty, expr.span)?;
                    return Ok(format!("(({ty})({value}))"));
                }
                return Ok(value);
            }
            E::RawInit { pointer, value } => {
                let pointer = self.ordered_operand(pointer, has_effect(value))?;
                let value = self.value(value)?;
                writeln!(self.out, "    *({pointer}) = {value};").unwrap();
                "((uint8_t)0)".into()
            }
            E::Inner(option) if option.ty.optional_boxed_payload().is_some() => {
                return self.value(option);
            }
            E::Inner(option) => format!("({}).payload", self.value(option)?),
            E::InlineC(inline) => return self.inline_c(expr, inline),
            E::Call(id, args, _, type_args) if type_args.is_empty() => {
                let symbol = self
                    .work
                    .externs
                    .get(id)
                    .or_else(|| self.work.ffi_definitions.get(id))
                    .cloned();
                let native = symbol.is_some();
                let symbol = symbol.unwrap_or_else(|| format!("hue_f{id}"));
                return self.call(expr, &symbol, args, native);
            }
            E::PackTraitRef { reference, methods }
            | E::PackTraitOwner {
                owner: reference,
                methods,
            } => {
                let Some((table, _)) = self.trait_tables.get(methods) else {
                    return Err(unsupported(expr.span, "trait value has no native witness"));
                };
                let table = plan::trait_table_symbol(*table);
                let reference = self.value(reference)?;
                let descriptor = self.types.trait_descriptor();
                format!("(({descriptor}){{(void *)({reference}), {table}}})")
            }
            E::PackTraitInline { value, methods } => {
                let Some(&member) = self.types.inline_trait_members.get(&value.ty) else {
                    return Err(unsupported(
                        expr.span,
                        "inline trait value has no native payload member",
                    ));
                };
                let Some((table, _)) = self.trait_tables.get(methods) else {
                    return Err(unsupported(expr.span, "trait value has no native witness"));
                };
                let table = plan::trait_table_symbol(*table);
                let value = self.value(value)?;
                format!(
                    "((hue_trait_inline){{.payload = {{.v{member} = {value}}}, .witness = {table}}})"
                )
            }
            E::BorrowTraitOwner(owner) => self.place(owner)?,
            E::BorrowTraitInline(value) => {
                let place = self.place(value)?;
                let address = self.save_address(value, &place)?;
                let descriptor = self.types.trait_descriptor();
                format!("(({descriptor}){{(void *)&({address}->payload), {address}->witness}})")
            }
            E::TraitOwnerData(owner) => {
                let ty = self.types.name(&expr.ty, expr.span)?;
                if matches!(owner.ty, Type::TraitRef(_)) {
                    let value = self.value(owner)?;
                    return Ok(format!("(({ty})({value}).data)"));
                }
                let place = self.place(owner)?;
                if matches!(owner.ty, Type::TraitInline(_)) {
                    format!("(({ty})&({place}).payload)")
                } else {
                    format!("(({ty})({place}).data)")
                }
            }
            E::CallTrait {
                receiver,
                slot,
                args,
            } => {
                return self.call_trait(expr, receiver, *slot, args);
            }
            E::FunctionRef(id) => return self.callback_address(*id, &expr.ty, expr.span),
            E::Record(fields) => {
                let temp = self.empty(expr)?;
                let Type::Record(record) = &expr.ty else {
                    unreachable!()
                };
                for (i, field) in fields {
                    let value = self.value(field)?;
                    let name = field_name(&expr.ty, *i);
                    if record.c_layout.is_some() && matches!(field.ty, Type::Inline(..)) {
                        writeln!(
                            self.out,
                            "    memcpy(&{temp}.{name}, &({value}), sizeof({temp}.{name}));"
                        )
                        .unwrap();
                    } else {
                        writeln!(self.out, "    {temp}.{name} = {value};").unwrap();
                    }
                }
                return Ok(temp);
            }
            E::Array(elements) => {
                if let Some(initializer)=unsigned_array_initializer(expr) {
                    let ty=self.types.name(&expr.ty,expr.span)?;
                    let literal=format!("hue_array_literal_{}",self.temporary);
                    writeln!(self.out,"    static const {ty} {literal} = {initializer};").unwrap();
                    // Keep ownership, mutability and address identity of the
                    // ordinary value: the static template is never exposed.
                    return self.snapshot(expr,&literal);
                }
                let temp = self.empty(expr)?;
                for (i, element) in elements.iter().enumerate() {
                    let value = self.value(element)?;
                    writeln!(self.out, "    {temp}.items[{i}] = {value};").unwrap();
                }
                return Ok(temp);
            }
            E::None if expr.ty.optional_boxed_payload().is_some() => "NULL".into(),
            E::None => return self.empty(expr),
            E::Some(payload) if expr.ty.optional_boxed_payload().is_some() => {
                return self.value(payload);
            }
            E::Some(payload) => {
                let payload = self.value(payload)?;
                let temp = self.empty(expr)?;
                writeln!(
                    self.out,
                    "    {temp}.present = true; {temp}.payload = {payload};"
                )
                .unwrap();
                return Ok(temp);
            }
            E::Len(array) => return self.length(array),
            E::Slice(array) => return self.slice(expr, array),
            E::Subslice { base, start, end } => return self.subslice(expr, base, start, end),
            _ => return Err(unsupported(expr.span, unsupported_expression(&expr.kind))),
        };
        Ok(value)
    }

    fn call(
        &mut self,
        expr: &Expr,
        symbol: &str,
        args: &[Expr],
        native: bool,
    ) -> Result<String, Diagnostic> {
        let mut call = format!("{symbol}(");
        let checked = match expr.kind {
            E::Call(id, ..) if native && self.work.trust_checks.contains_key(&id) => Some(id),
            _ => None,
        };
        let mut captured = Vec::new();
        let last_effect = args.iter().rposition(has_effect);
        for (i, arg) in args.iter().enumerate() {
            if i != 0 {
                call.push_str(", ");
            }
            let snapshot = last_effect.is_some_and(|last| i < last);
            if native && crate::ffi::c_slice_element(&arg.ty).is_some() {
                let view = self.value(arg)?;
                let view = self.snapshot(arg, &view)?;
                write!(call, "{view}.data, {view}.len").unwrap();
                if checked.is_some() {
                    captured.push(view);
                }
            } else {
                // Snapshot input scalars before the native call. A later
                // argument or the callee may change the original storage.
                let save = checked.is_some() && matches!(arg.ty, Type::Int(_));
                let value = self.ordered_operand(arg, snapshot || save)?;
                call.push_str(&value);
                if checked.is_some() {
                    captured.push(value);
                }
            }
        }
        call.push(')');
        if native && expr.ty == Type::Unit {
            writeln!(self.out, "    {call};").unwrap();
            Ok("((uint8_t)0)".into())
        } else {
            let result = self.snapshot(expr, &call)?;
            if let Some(id) = checked {
                for guard in &self.work.trust_checks[&id] {
                    let condition = c_trust_predicate(&guard.predicate, &result, &captured);
                    writeln!(self.out, "    if (!({condition})) __builtin_trap();").unwrap();
                }
            }
            Ok(result)
        }
    }

    fn inline_c(&mut self, expr: &Expr, inline: &InlineC) -> Result<String, Diagnostic> {
        self.call(expr, &inline_name(inline), &inline.arguments, true)
    }

    fn call_trait(
        &mut self,
        expr: &Expr,
        receiver: &Expr,
        slot: usize,
        args: &[Expr],
    ) -> Result<String, Diagnostic> {
        let method = plan::trait_call_method(&expr.ty, expr.span, receiver, slot, args)?;
        let ret = self.types.name(&method.ret, expr.span)?;
        let value = self.value(receiver)?;
        let receiver = self.snapshot(receiver, &value)?;
        let mut parameters = String::from("void *");
        for ty in &method.params {
            write!(parameters, ", {}", self.types.name(ty, expr.span)?).unwrap();
        }
        let mut call =
            format!("(({ret} (*)({parameters}))({receiver}.witness[{slot}]))({receiver}.data");
        let last_effect = args.iter().rposition(has_effect);
        for (index, argument) in args.iter().enumerate() {
            let value =
                self.ordered_operand(argument, last_effect.is_some_and(|last| index < last))?;
            write!(call, ", {value}").unwrap();
        }
        call.push(')');
        self.snapshot(expr, &call)
    }

    fn callback_address(&mut self, id: usize, ty: &Type, span: Span) -> Result<String, Diagnostic> {
        if let Type::Function { params, ret, .. } = ty
            && crate::ffi::c_callback_type(ty)
            && !self.work.externs.contains_key(&id)
        {
            if let Some(symbol) = self.work.ffi_definitions.get(&id) {
                return Ok(symbol.clone());
            }
            if crate::ffi::copy_callback(ty) && let Type::Ptr { inner, .. } = &params[0] {
                self.work.copy_callbacks.insert(id, ((**inner).clone(), span));
                return Ok(format!("hue_copy_callback_{id}"));
            }
            if **ret == Type::Unit {
                self.work
                    .void_callbacks
                    .entry(id)
                    .or_insert_with(|| (params.clone(), span));
                return Ok(format!("hue_c_callback_{id}"));
            }
            return Ok(format!("hue_f{id}"));
        }
        Err(unsupported(
            span,
            "C callback needs a named Hue function with a scalar C signature",
        ))
    }

    fn ordered_operand(&mut self, expr: &Expr, later_effect: bool) -> Result<String, Diagnostic> {
        let value = self.value(expr)?;
        if later_effect && !matches!(expr.kind, E::Int(_) | E::Bool(_) | E::Char(_) | E::Unit) {
            self.snapshot(expr, &value)
        } else {
            Ok(value)
        }
    }

    fn empty(&mut self, expr: &Expr) -> Result<String, Diagnostic> {
        self.snapshot(expr, "{0}")
    }

    fn binary(
        &mut self,
        expr: &Expr,
        op: BinOp,
        left: &Expr,
        right: &Expr,
    ) -> Result<String, Diagnostic> {
        if let Type::Simd(lane, n) = &expr.ty {
            if !matches!(&**lane, Type::CFloat(_)) {
                return Err(unsupported(
                    expr.span,
                    "integer SIMD arithmetic needs an explicit wrapping operation",
                ));
            }
            let lhs = self.value(left)?;
            let lhs = self.snapshot(left, &lhs)?;
            let rhs = self.value(right)?;
            let rhs = self.snapshot(right, &rhs)?;
            let ty = self.types.name(&expr.ty, expr.span)?;
            let result = self.temp(&ty, None);
            let symbol = match op {
                BinOp::Add => "+",
                BinOp::Sub => "-",
                BinOp::Mul => "*",
                BinOp::Div => "/",
                _ => return Err(unsupported(expr.span, "unsupported SIMD operator")),
            };
            for i in 0..*n {
                writeln!(
                    self.out,
                    "    {result}.items[{i}] = {lhs}.items[{i}] {symbol} {rhs}.items[{i}];"
                )
                .unwrap();
            }
            return Ok(result);
        }
        match op {
            BinOp::And | BinOp::Or => {
                // Walk the left spine iteratively. Each right operand (including
                // any effects) still executes only inside its original guard.
                let mut terms = Vec::new();
                let mut first = expr;
                while let E::Binary(op @ (BinOp::And | BinOp::Or), left, right) = &first.kind {
                    terms.push((first, *op, right));
                    first = left;
                }
                let mut value = self.value(first)?;
                for (node, op, right) in terms.into_iter().rev() {
                    let result = self.snapshot(node, &value)?;
                    let prefix = if op == BinOp::And { "" } else { "!" };
                    writeln!(self.out, "    if ({prefix}{result}) {{").unwrap();
                    let second = self.value(right)?;
                    writeln!(self.out, "    {result} = {second};\n    }}").unwrap();
                    value = result;
                }
                Ok(value)
            }
            BinOp::Coalesce if left.ty.optional_boxed_payload().is_some() => {
                let pending = self.value(left)?;
                let result = self.snapshot(expr, &pending)?;
                writeln!(self.out, "    if ({result} == NULL) {{").unwrap();
                let fallback = self.value(right)?;
                writeln!(self.out, "    {result} = {fallback};\n    }}").unwrap();
                Ok(result)
            }
            BinOp::Eq | BinOp::Ne
                if tagged_owner(&left.ty)
                    && (matches!(left.kind, E::None) || matches!(right.kind, E::None)) =>
            {
                let option = if matches!(left.kind, E::None) {
                    right
                } else {
                    left
                };
                let named = projected_place(option);
                let value = if named {
                    self.place(option)?
                } else {
                    let value = self.value(option)?;
                    self.snapshot(option, &value)?
                };
                let neg = if op == BinOp::Eq { "!" } else { "" };
                let result = self.snapshot(expr, &format!("{neg}({value}).present"))?;
                if !named {
                    self.drop_owned_value(&value, &option.ty);
                }
                Ok(result)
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
                let named = projected_place(option);
                let pointer = if named {
                    self.place(option)?
                } else {
                    self.value(option)?
                };
                let operator = if op == BinOp::Eq { "==" } else { "!=" };
                let result = self.snapshot(expr, &format!("{pointer} {operator} NULL"))?;
                if !named {
                    self.drop_owner(&pointer);
                }
                Ok(result)
            }
            BinOp::Coalesce => {
                let first = self.value(left)?;
                let ty = self.types.name(&expr.ty, expr.span)?;
                let result = self.temp(&ty, None);
                writeln!(
                    self.out,
                    "    if (({first}).present) {{ {result} = ({first}).payload; }} else {{"
                )
                .unwrap();
                let second = self.value(right)?;
                writeln!(self.out, "    {result} = {second};\n    }}").unwrap();
                Ok(result)
            }
            BinOp::Eq | BinOp::Ne if left.ty == Type::String => {
                let lhs=self.value(left)?;
                let lhs=self.snapshot(left,&lhs)?;
                let rhs=self.value(right)?;
                let rhs=self.snapshot(right,&rhs)?;
                let equal=format!("(({lhs}).len == ({rhs}).len && (({lhs}).len == 0 || memcmp(({lhs}).data, ({rhs}).data, ({lhs}).len) == 0))");
                Ok(if op==BinOp::Eq {equal}else{format!("(!{equal})")})
            }
            BinOp::Eq | BinOp::Ne if matches!(left.ty, Type::Record(_)) => {
                // Materialize computed operands once. An effectful right operand
                // may also mutate storage denoted by a simple left operand.
                let left_value = self.value(left)?;
                let left_value = if has_effect(right) || !stable_aggregate_operand(left) {
                    self.snapshot(left, &left_value)?
                } else {
                    left_value
                };
                let right_value = self.value(right)?;
                let right_value = if stable_aggregate_operand(right) {
                    right_value
                } else {
                    self.snapshot(right, &right_value)?
                };
                let equal = aggregate_equality(&left.ty, &left_value, &right_value, expr.span)?;
                if op == BinOp::Eq {
                    Ok(equal)
                } else {
                    Ok(format!("(!{equal})"))
                }
            }
            _ => {
                let first = self.ordered_operand(left, has_effect(right))?;
                let second = self.value(right)?;
                let operator = match op {
                    BinOp::Add => "+",
                    BinOp::Sub => "-",
                    BinOp::Mul => "*",
                    BinOp::Div => "/",
                    BinOp::Rem => "%",
                    BinOp::Eq => "==",
                    BinOp::Ne => "!=",
                    BinOp::Lt => "<",
                    BinOp::Le => "<=",
                    BinOp::Gt => ">",
                    BinOp::Ge => ">=",
                    BinOp::And | BinOp::Or | BinOp::Coalesce => unreachable!(),
                };
                let suffix = if matches!(left.ty, Type::Option(_))
                    && matches!(op, BinOp::Eq | BinOp::Ne)
                    && (matches!(left.kind, E::None) || matches!(right.kind, E::None))
                {
                    ".present"
                } else {
                    ""
                };
                Ok(format!("(({first}){suffix} {operator} ({second}){suffix})"))
            }
        }
    }

    fn length(&mut self, array: &Expr) -> Result<String, Diagnostic> {
        let n = match &array.ty {
            ty if utf8_view(ty) => return Ok(format!("({}).len", self.value(array)?)),
            Type::Inline(_, n) => {
                let _ = self.place(array)?;
                *n
            }
            Type::HeapArray(_) | Type::DataArray(..) => {
                let value = self.place(array)?;
                return Ok(format!("({value}).len"));
            }
            Type::Ptr { inner, .. } => {
                let value = self.value(array)?;
                match inner.as_ref() {
                    Type::Inline(_, n) => *n,
                    Type::Slice(_) => return Ok(format!("({value}).len")),
                    Type::HeapArray(_) | Type::DataArray(..) => {
                        return Ok(format!("({value})->len"));
                    }
                    _ => return Err(unsupported(array.span, "length of a non-array view")),
                }
            }
            _ => return Err(unsupported(array.span, "length of a non-inline array")),
        };
        Ok(format!("UINT64_C({n})"))
    }

    fn try_push(
        &mut self,
        array: &Expr,
        element: &Expr,
        spare: bool,
    ) -> Result<String, Diagnostic> {
        let Type::HeapArray(item) = &array.ty else {
            return Err(unsupported(array.span, "push requires an owning array"));
        };
        let place = self.place(array)?;
        let value = self.value(element)?;
        let header = format!("({place})");
        let len = format!("{header}.len");
        let data = format!("{header}.data");
        if spare {
            writeln!(self.out, "    {data}[{len}] = {value};").unwrap();
            writeln!(self.out, "    ++{len};").unwrap();
            return Ok("true".into());
        }
        let value = self.snapshot(element, &value)?;
        let cap = format!("{header}.cap");
        let success = self.temp("bool", Some(&format!("{len} < {cap}")));
        if self.allocator != crate::ir::AllocatorMode::Refuse {
            let type_name = self.types.name(item, element.span)?;
            let limit = if self.slot_layout.is_some() {
                format!(
                    "(UINT64_C({}) / sizeof({type_name}))",
                    crate::ir::CUSTOM_SLOT_BYTES
                )
            } else {
                format!("((size_t)PTRDIFF_MAX / sizeof({type_name}))")
            };
            let initial = crate::ir::INITIAL_GROWABLE_CAPACITY;
            writeln!(self.out, "    if (!{success} && {cap} < {limit}) {{").unwrap();
            let requested = self.temp(
                "size_t",
                Some(&format!(
                    "{cap} == 0 ? ({initial} < {limit} ? {initial} : {limit}) : {cap} > {limit} / 2 ? {limit} : {cap} * 2"
                )),
            );
            let resize = if let crate::ir::AllocatorMode::SlotProvider(provider) = self.allocator {
                let kind = self
                    .slot_layout
                    .expect("custom pool layout")
                    .array(item, element.span)?;
                format!(
                    "hue_c_slot_resize(UINT64_C({provider}), UINT64_C({kind}), {data}, {len} * sizeof({type_name}), {requested} * sizeof({type_name}), _Alignof({type_name}))"
                )
            } else if self.work.freestanding {
                return Err(unsupported(
                    array.span,
                    "firmware array growth requires a fixed-slot provider or Refuse",
                ));
            } else {
                format!("realloc({data}, {requested} * sizeof({type_name}))")
            };
            let resized = self.temp(&format!("{type_name} *"), Some(&resize));
            writeln!(
                self.out,
                "        if ({resized} != NULL) {{\n            {data} = {resized};\n            {cap} = {requested};\n            {success} = true;\n        }}\n    }}"
            )
            .unwrap();
        }
        writeln!(
            self.out,
            "    if ({success}) {{\n        {data}[{len}] = {value};\n        ++{len};\n    }}"
        )
        .unwrap();
        if item.needs_drop() {
            writeln!(self.out, "    else {{").unwrap();
            self.drop_owned_value(&value, item);
            self.out.push_str("    }\n");
        }
        Ok(success)
    }

    fn data_push(
        &mut self,
        array: &Expr,
        item: &Expr,
        fallible: bool,
    ) -> Result<String, Diagnostic> {
        let Type::DataArray(_, capacity) = array.ty else {
            return Err(unsupported(array.span, "push requires a data-stack array"));
        };
        let region = if let E::Local(id)=array.kind {
            self.work.virtual_data_locals.contains(&id).then(||format!("hue_data_region_v{id}"))
        } else { None };
        let array = self.place(array)?;
        let len = format!("({array}).len");
        let data = format!("({array}).data");
        let value = self.value(item)?;
        // Evaluate the candidate before reading len, including on refusal.
        let value = self.snapshot(item, &value)?;
        // The logical length is independently verified to stay within the
        // declared capacity. Committed pages are monotonic until lexical End.
        // Only a page boundary needs the provider call.
        let commit = region.map(|r| {
            let bytes = format!("(({len} + 1) * sizeof(*{data}))");
            format!("({bytes} <= {r}.committed || hue_ds_prefix(&{r}, {bytes}))")
        });
        if !fallible {
            if let Some(commit) = &commit { writeln!(self.out, "    if (!{commit}) __builtin_trap();").unwrap(); }
            writeln!(self.out, "    {data}[{len}] = {value};").unwrap();
            writeln!(self.out, "    ++{len};").unwrap();
            return Ok("((uint8_t)0)".into());
        }

        // The verifier proves the try_push result from logical capacity.
        // OS exhaustion must terminate, not manufacture an unexpected false.
        let success = self.temp("bool", Some(&format!("{len} < UINT64_C({capacity})")));
        writeln!(self.out, "    if ({success}) {{").unwrap();
        if let Some(commit) = commit {
            writeln!(self.out, "        if (!{commit}) __builtin_trap();").unwrap();
        }
        writeln!(self.out, "        {data}[{len}] = {value};\n        ++{len};\n    }}").unwrap();
        Ok(success)
    }

    fn data_remove(&mut self,expr:&Expr,array:&Expr,index:&Expr)->Result<String,Diagnostic>{
        let index_value=self.value(index)?;
        let index=self.snapshot(index,&index_value)?;
        let array=self.place(array)?;
        let result=self.empty(expr)?;
        let len=format!("({array}).len");
        let cursor=self.temp("uint64_t",None);
        // Forward element assignment is overlap-safe because each destination
        // precedes its source. Freestanding C does not require a libc call.
        writeln!(self.out,"    if ({index} < {len}) {{\n        {result}.payload=({array}).data[{index}];\n        {result}.present=true;\n        --{len};\n        for ({cursor}={index};{cursor}<{len};++{cursor}) ({array}).data[{cursor}]=({array}).data[{cursor}+1];\n    }}").unwrap();
        Ok(result)
    }

    fn data_pop(&mut self, expr: &Expr, array: &Expr) -> Result<String, Diagnostic> {
        let array = self.place(array)?;
        let result = self.empty(expr)?;
        let len = format!("({array}).len");
        writeln!(
            self.out,
            "    if ({len} != 0) {{\n        --{len};\n        {result}.payload = ({array}).data[{len}];\n        {result}.present = true;\n    }}"
        )
        .unwrap();
        Ok(result)
    }

    fn slice(&mut self, expr: &Expr, array: &Expr) -> Result<String, Diagnostic> {
        let source = self.value(array)?;
        if array.ty == Type::String {
            return Ok(source);
        }
        let Type::Ptr { inner, .. } = &array.ty else {
            return Err(unsupported(
                array.span,
                "slice source is not a typed array pointer",
            ));
        };
        match inner.as_ref() {
            Type::Slice(_) => Ok(source),
            Type::Inline(_, n) | Type::Simd(_, n) => {
                self.snapshot(expr, &format!("{{ ({source})->items, UINT64_C({n}) }}"))
            }
            Type::HeapArray(_) | Type::DataArray(..) => {
                self.snapshot(expr, &format!("{{ ({source})->data, ({source})->len }}"))
            }
            _ => Err(unsupported(
                array.span,
                "slice source is not inline storage",
            )),
        }
    }

    fn subslice(
        &mut self,
        expr: &Expr,
        base: &Expr,
        start: &Expr,
        end: &Expr,
    ) -> Result<String, Diagnostic> {
        let effectful_end = has_effect(end);
        let data = self.array_data(base, has_effect(start) || effectful_end)?;
        let start = self.ordered_operand(start, effectful_end)?;
        let end = self.value(end)?;
        // The empty heap array uses a null data pointer. C does not define
        // pointer arithmetic on null, even when the increment is zero.
        let data = if matches!(base.ty, Type::Inline(..) | Type::DataArray(..))
            || matches!(&base.ty, Type::Ptr { inner, .. } if matches!(inner.as_ref(), Type::Inline(..) | Type::DataArray(..)))
        {
            format!("({data}) + ({start})")
        } else {
            format!("(({start}) == 0 ? ({data}) : ({data}) + ({start}))")
        };
        self.snapshot(expr, &format!("{{ {data}, ({end}) - ({start}) }}"))
    }
}

fn field_name(ty: &Type, field: usize) -> String {
    match ty {
        Type::Record(record) if record.c_layout.is_some() => record.fields[field].name.clone(),
        _ => format!("f{field}"),
    }
}

fn stable_aggregate_operand(expr: &Expr) -> bool {
    matches!(expr.kind, E::Local(_) | E::Static(_))
}

fn aggregate_equality(
    ty: &Type,
    left: &str,
    right: &str,
    span: Span,
) -> Result<String, Diagnostic> {
    match ty {
        Type::Unit => Ok("true".into()),
        Type::Bool | Type::Char | Type::Int(_) | Type::CFloat(_) => {
            Ok(format!("(({left}) == ({right}))"))
        }
        Type::Record(record) => {
            let compare_field = |field: usize| {
                let name = field_name(ty, field);
                aggregate_equality(
                    &record.fields[field].ty,
                    &format!("({left}).{name}"),
                    &format!("({right}).{name}"),
                    span,
                )
            };
            let mut comparisons = Vec::with_capacity(record.fields.len());
            if let Some(payloads) = &record.enum_payloads {
                comparisons.push(compare_field(0)?);
                let tag_name = field_name(ty, 0);
                for (tag, field) in payloads.iter().enumerate() {
                    if let Some(field) = field {
                        // The matching tag selects the only initialized union member.
                        let payload = compare_field(*field)?;
                        comparisons.push(format!("(({left}).{tag_name} != {tag} || {payload})"));
                    }
                }
            } else {
                for field in 0..record.fields.len() {
                    comparisons.push(compare_field(field)?);
                }
            }
            if comparisons.is_empty() {
                Ok("true".into())
            } else {
                Ok(format!("({})", comparisons.join(" && ")))
            }
        }
        _ => Err(unsupported(span, format!("equality of `{ty}`"))),
    }
}

fn native_c_array(expr: &Expr) -> bool {
    matches!(expr.ty, Type::Inline(..))
        && match &expr.kind {
            E::Field(base, _) => {
                matches!(&base.ty, Type::Record(record) if record.c_layout.is_some())
            }
            E::Index(base, _) => native_c_array(base),
            _ => false,
        }
}

fn thin_pointer(ty: &Type) -> bool {
    match ty {
        Type::Ptr { inner, .. } | Type::RawPtr { inner, .. } => {
            !matches!(inner.as_ref(), Type::Slice(_))
        }
        _ => false,
    }
}

/// Render validated comparisons against the already evaluated call operands.
fn c_trust_predicate(expr: &plan::TrustPredicate, result: &str, args: &[String]) -> String {
    use plan::{TrustBound as B, TrustPredicate as P};
    match expr {
        P::Compare(op, bound) => {
            let op = match op {
                BinOp::Eq => "==",
                BinOp::Ne => "!=",
                BinOp::Lt => "<",
                BinOp::Le => "<=",
                BinOp::Gt => ">",
                BinOp::Ge => ">=",
                _ => unreachable!("validated trust comparison"),
            };
            let rhs = match *bound {
                B::Literal(value) => format!("UINT64_C({value})"),
                B::Scalar(i) => format!("(uint64_t)({})", args[i]),
                B::SliceLength(i) => format!("{}.len", args[i]),
            };
            format!("((uint64_t)({result}) {op} {rhs})")
        }
        P::And(a, b) | P::Or(a, b) => {
            let op = if matches!(expr, P::And(..)) {
                "&&"
            } else {
                "||"
            };
            let left = c_trust_predicate(a, result, args);
            let right = c_trust_predicate(b, result, args);
            format!("({left} {op} {right})")
        }
    }
}

/// Recurse through operands to find effects that must be emitted before a use.
fn has_effect(expr: &Expr) -> bool {
    if expr.ty.needs_drop() {
        return true;
    }
    match &expr.kind {
        E::Call(..)
        | E::CallIndirect(..)
        | E::CallTrait { .. }
        | E::InlineC(_)
        | E::HashMap(..)
        | E::OwnedString(..)
        | E::TryPush(..)
        | E::PushWithinCapacity(..)
        | E::DataPush { .. }
        | E::DataPop(_)
        | E::DataClear(_)
        | E::DataTruncate(..)
        | E::DataRemove(..)
        | E::RawInit { .. } => true,
        E::Borrow { place: value, .. }
        | E::PackTraitRef {
            reference: value, ..
        }
        | E::PackTraitOwner { owner: value, .. }
        | E::PackTraitInline { value, .. }
        | E::RawToRef { pointer: value, .. }
        | E::Deref(value)
        | E::Field(value, _)
        | E::Neg(value)
        | E::IntCast(value)
        | E::EnumRetype(value)
        | E::Not(value)
        | E::RawIsNull(value)
        | E::Inner(value)
        | E::Len(value)
        | E::DataCapacity(value)
        | E::Slice(value)
        | E::StringFromBytes(value)
        | E::Some(value) => has_effect(value),
        E::BorrowTraitOwner(owner) | E::BorrowTraitInline(owner) | E::TraitOwnerData(owner) => {
            !matches!(owner.kind, E::Local(_))
        }
        E::Binary(_, left, right) | E::IntBits(_, left, right) | E::Index(left, right) => {
            has_effect(left) || has_effect(right)
        }
        E::Subslice { base, start, end } => {
            has_effect(base) || has_effect(start) || has_effect(end)
        }
        E::Record(fields) => fields.iter().any(|(_, value)| has_effect(value)),
        E::Simd(
            crate::ir::SimdOp::CopyToSlice
            | crate::ir::SimdOp::StoreChunkProven
            | crate::ir::SimdOp::StoreChunkIfPresent
            | crate::ir::SimdOp::ScatterPointers
            | crate::ir::SimdOp::ScatterPointersSelect
            | crate::ir::SimdOp::StoreSelect
            | crate::ir::SimdOp::StoreSelectProven
            | crate::ir::SimdOp::Scatter
            | crate::ir::SimdOp::ScatterSelect
            | crate::ir::SimdOp::ScatterProven
            | crate::ir::SimdOp::ScatterSelectProven
            | crate::ir::SimdOp::LaneSet
            | crate::ir::SimdOp::LaneSetChecked,
            _,
        ) => true,
        E::Array(items) | E::DataArray(items) | E::Simd(_, items) => items.iter().any(has_effect),
        _ => false,
    }
}

fn unsupported_expression(kind: &E) -> &'static str {
    match kind {
        E::Alloc(_) | E::HeapArray(_) | E::Push(..) => "heap allocation and growth",
        E::DataArray(_) => "data-stack array construction requires a named region",
        E::Shared(..) | E::Slots(..) => "shared ownership or slot storage",
        E::FunctionRef(_) | E::CallIndirect(..) => "indirect function calls",
        E::Call(..) => "generic calls without a resolved concrete body",
        E::Text(_) => "text values",
        _ => "expression has no supported runtime representation",
    }
}

#[cfg(test)]
mod tests {
    use std::{
        env, fs,
        process::Command,
        sync::atomic::{AtomicUsize, Ordering},
        time::SystemTime,
    };

    use crate::{Session, Settings};

    use super::*;

    fn check(source: &str, settings: Settings) -> Check {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let nonce = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let index = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!(
            "hue-native-test-{}-{nonce}-{index}",
            std::process::id()
        ));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("main.hue");
        fs::write(&path, source).unwrap();
        let result = Session::default().check(&path, settings);
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
        result
    }

    #[test]
    fn library_header_is_a_public_abi_not_the_translation_unit() {
        let checked = check(
            r#"
            #[layout(C)]
            struct Point { x: i32, y: i32 }
            fn private(n: i32) -> i32 { n }
            ffi export fn origin(n: i32) -> Point symbol: "get_point" {
                Point { x: private(n), y: 0 }
            }
            ffi export fn answer() -> i32 { 42 }
            "#,
            Settings::default(),
        );
        let header = c_library_header(&checked).unwrap();
        assert!(
            header.contains("struct Point { int32_t x; int32_t y; };"),
            "{header}"
        );
        assert!(
            header.contains("struct Point get_point(int32_t n);"),
            "{header}"
        );
        assert!(header.contains("int32_t answer(void);"));
        assert!(header.contains("#define HUE_EXTERNAL_TAG_Point"));
        assert!(!header.contains("private") && !header.contains("hue_f"));
        let source = emit_c_archive(&checked, Optimizations::default()).unwrap();
        assert_eq!(source.exports, ["answer", "get_point"]);
    }

    #[test]
    fn bridge_header_includes_native_imports_and_cxx_linkage() {
        let checked = check(
            r#"
            trusted ffi fn vendor_add(left: i32, right: i32) -> i32 effects: [];
            ffi export fn hue_value(value: i32) -> i32 { vendor_add(value, 1) }
            fn main() -> i32 { hue_value(41) }
            "#,
            Settings::default(),
        );
        assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);
        let header = c_bridge_header(&checked).unwrap();
        assert!(header.contains("extern \"C\""), "{header}");
        assert!(
            header.contains("int32_t vendor_add(int32_t left, int32_t right) HUE_NOEXCEPT;"),
            "{header}"
        );
        assert!(
            header.contains("int32_t hue_value(int32_t value) HUE_NOEXCEPT;"),
            "{header}"
        );
        assert!(
            header.contains("_WIN64") || header.contains("System V"),
            "{header}"
        );
    }

    #[test]
    fn bridge_header_rejects_cpp_keyword_as_linker_name() {
        let checked = check(
            r#"ffi export fn safe_name() -> i32 symbol: "class" { 1 }
               fn main() -> i32 { 0 }"#,
            Settings::default(),
        );
        assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);
        assert!(
            c_bridge_header(&checked)
                .unwrap_err()
                .reason
                .join(" ")
                .contains("C++17")
        );
    }

    #[test]
    fn bridge_header_allows_an_executable_with_no_exports_or_imports() {
        let checked = check("fn main() -> i32 { 0 }", Settings::default());
        assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);
        let header = c_bridge_header(&checked).unwrap();
        assert!(header.contains("#pragma once"), "{header}");
        assert!(header.contains("Hue C ABI scalar layout"), "{header}");
    }

    #[test]
    #[ignore = "requires gcc and g++ on PATH"]
    fn bridge_header_compiles_as_c11_and_cpp17_with_callbacks_handles_and_arrays() {
        let checked = check(
            r#"
            #[layout(C)]
            struct Pair { value: i32, items: [u16; 2] }
            trusted ffi fn callback_apply(callback: fn(i32) -> i32, value: i32) -> i32
                effects: [Call(callback)];
            trusted ffi @fn handle_create(value: i32) -> ^mut ()
                effects: [Alloc, Acquire(handle_close)];
            trusted ffi fn handle_close(handle: ^mut ())
                effects: [Release(handle)];
            ffi export fn hue_pair(pair: Pair) -> i32 { pair.value }
            fn main() -> i32 { 0 }
            "#,
            Settings::default(),
        );
        assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);
        let header = c_bridge_header(&checked).unwrap();
        assert!(header.contains("HUE_NOEXCEPT"), "{header}");
        assert!(header.contains("std::is_same"), "{header}");
        assert!(
            header
                .lines()
                .any(|line| line.starts_with("typedef ") && !line.contains("HUE_NOEXCEPT")),
            "callback typedef unexpectedly carries C++ noexcept\n{header}"
        );
        assert!(header.contains("struct Pair"), "{header}");
        assert!(header.contains("items[2]"), "{header}");
        assert!(header.contains("void * handle_create"), "{header}");

        let root = env::temp_dir().join(format!(
            "hue-bridge-header-{}-{}",
            std::process::id(),
            SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let header_path = root.join("bridge.h");
        let c_path = root.join("bridge.c");
        let cpp_path = root.join("bridge.cpp");
        let c_obj = root.join("bridge-c.o");
        let cpp_obj = root.join("bridge-cpp.o");
        fs::write(&header_path, &header).unwrap();
        fs::write(
            &c_path,
            "#include \"bridge.h\"\nstatic int32_t callback(int32_t x) { return x + 1; }\nint c_probe(void) { struct Pair p = { 7, { 1, 2 } }; (void)callback_apply(callback, p.value); return hue_pair(p); }\n",
        )
        .unwrap();
        fs::write(
            &cpp_path,
            "#include \"bridge.h\"\nstatic int32_t callback(int32_t x) noexcept { return x + 1; }\nint cpp_probe() { Pair p{7, {1, 2}}; (void)callback_apply(callback, p.value); return hue_pair(p); }\n",
        )
        .unwrap();
        let gcc = "gcc";
        let gxx = "g++";
        let c_status = Command::new(gcc)
            .args(["-std=c11", "-c"])
            .arg(&c_path)
            .arg("-o")
            .arg(&c_obj)
            .status()
            .unwrap();
        assert!(
            c_status.success(),
            "gcc failed for {}",
            header_path.display()
        );
        let cpp_status = Command::new(gxx)
            .args(["-std=c++17", "-c"])
            .arg(&cpp_path)
            .arg("-o")
            .arg(&cpp_obj)
            .status()
            .unwrap();
        assert!(
            cpp_status.success(),
            "g++ failed for {}\n{header}",
            header_path.display()
        );
        assert!(c_obj.exists() && cpp_obj.exists());
        let mut wrong = Command::new(gcc);
        wrong.args(["-std=c11", "-fsyntax-only"]);
        if cfg!(windows) {
            wrong.args(["-U_WIN64", "-D_WIN32"]);
        } else {
            wrong.arg("-D_WIN32");
        }
        wrong.arg(&c_path);
        assert!(
            !wrong.output().unwrap().status.success(),
            "ABI guard accepted a mismatched target"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn library_header_requires_an_actual_native_export() {
        let checked = check("pub fn hidden() -> i32 { 42 }", Settings::default());
        let error = c_library_header(&checked).unwrap_err();
        assert!(
            error.reason.join(" ").contains("ffi export fn"),
            "{error:?}"
        );
    }

    #[test]
    fn library_header_uses_the_lowered_option_record() {
        let checked = check(
            "ffi export fn optional(n: i32) -> Option<i32> { Option::Some(n) }",
            Settings::default(),
        );
        let header = c_library_header(&checked).unwrap();
        assert!(header.contains("uint8_t tag; int32_t item;"), "{header}");
        assert!(header.contains(" optional(int32_t n);"), "{header}");
        assert!(!header.contains("Option<"));
    }

    #[test]
    fn ape_checks_whole_file_edges_and_record_layout() {
        use crate::resolve::{PackageGraph, PackageKind, SourcePackage};

        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/ape_cli");
        let graph = PackageGraph {
            name: "ape_cli".into(),
            root: SourcePackage {
                entry: root.join("main.hue"),
                source_root: root.clone(),
                kind: PackageKind::Exe,
                dependencies: BTreeSet::new(),
            },
            dependencies: BTreeMap::new(),
            target: None,
            ape: true,
            firmware: None,
            forbid_heap: false,
            asset_limits: Default::default(),
            native_interfaces: Default::default(),
            package_dirs: [root].into(),
        };
        let program = r#"
            use std::ffi::CStr;
            use std::fs::File;
            @fn main() -> i32 {
                let path = CStr::literal("input.bin");
                let mut data: [u8; 1] = [0];
                let read = File::read_all@(path, &mut data);
                if read.status != 0 { return 1; }
                let written = File::write_all@(CStr::literal("output.bin"), &data);
                written.status
            }
        "#;
        let mut session = Session::default();
        let checked = session.check_edited_package(&graph, Settings::default(), program.into());
        assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);
        assert!(emit_cranelift(&checked, false, false).is_err());
        let c = emit(&checked).unwrap();
        assert!(c.header.contains("Hue APE LP64 alignment"));
        assert!(c.header.contains("Hue field layout"));
        assert_eq!(c.c_sources.len(), 1);
        assert!(c.c_sources[0].0.ends_with("fs/native.c"));
        assert!(c.foreign_units.is_empty());

        // A permitted wrapper must not also authorize the caller to use
        // the very same low-level symbols through File::open and File::close.
        let direct = program.replace(
            "written.status",
            "let mut status: i32 = 0;
             let file = File::open@(path, 0, &mut status);
             if !file.is_null() { File::close(file); }
             written.status",
        );
        let rejected = session.check_edited_package(&graph, Settings::default(), direct);
        assert!(
            rejected
                .diagnostics
                .iter()
                .any(|d| {
                    d.code == "HUE-PKG004"
                        && d.message.contains("does not yet support explicit native provider method bindings")
                        && d.related.iter().any(|edge| edge.message.contains("references std::fs::hue_fs_open"))
                }),
            "{:?}",
            rejected.diagnostics
        );
        assert!(emit(&rejected).is_err());
    }

    #[test]
    fn data_enum_layout_and_field_projections_emit_for_both_backends() {
        let checked = check(
            r#"
            enum Packet { Empty, Byte(u8), Wide { size: usize } }

            fn packet() -> Packet { Packet::Wide { size: 9 } }

            fn main() -> i32 {
                #[assert(align_of::<Packet>() == 8)];
                #[assert(size_of::<[Packet; 2]>() == 32)];
                match packet() {
                    Packet::Empty => 1,
                    Packet::Byte(value) => if value == 8 { 0 } else { 2 },
                    Packet::Wide { size } => if size == 9 { 0 } else { 3 },
                }
            }
            "#,
            Settings::default(),
        );
        assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
        let c = emit(&checked).unwrap();
        assert!(c.header.contains("union { "));
        assert!(c.header.contains("Hue field layout"));
        emit_cranelift(&checked, false, false).unwrap();

        let rejected = check(
            "enum Packet { Empty, Byte(u8) } ffi export fn native(value: Packet) {}",
            Settings::default(),
        );
        assert!(
            rejected
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == "HUE-F002"),
            "{:#?}",
            rejected.diagnostics,
        );
    }

    #[test]
    fn decimal_float_literals_emit_at_their_declared_width() {
        let checked = check(
            r#"
            fn scale(x: f32) -> f32 { x * 3.14159 }
            fn degree() -> f64 { -12.5 }

            fn main() -> i32 {
                let one: f32 = 1.0;
                let expected: f32 = 3.14159;
                let zero: f64 = 0.0;
                if scale(one) == expected && degree() < zero { 0 } else { 1 }
            }
            "#,
            Settings::default(),
        );
        assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
        let c = emit(&checked).unwrap();
        assert!(c.units[0].contains("3.14159e0f"));
        assert!(c.units[0].contains("1.25e1"));
        let native = emit_cranelift(&checked, false, true).unwrap();
        let ir = native.code.ir.unwrap();
        assert!(ir.contains("f32const"));
        assert!(ir.contains("f64const"));
    }

    #[test]
    fn aggregate_equality_dispatches_on_the_active_payload() {
        let checked = check(
            r#"
            enum Packet { Empty, Byte(u8), Wide { size: usize }, Decimal(f32) }
            enum State { Ready, Byte(u8) }
            struct Message { ok: bool, payload: Packet }

            fn same(left: Message, right: Message) -> bool { left == right }
            fn replace(state: &mut State) -> State {
                *state = State::Ready;
                State::Byte(10)
            }
            fn compare_before_write(state: &mut State) -> bool { *state == replace(state) }

            fn main() -> i32 {
                let left = Message { ok: true, payload: Packet::Decimal(-0.0) };
                let right = Message { ok: true, payload: Packet::Decimal(0.0) };
                let mut state: State = State::Byte(10);
                let snapshot_ok = compare_before_write(&mut state);
                if same(left, right) && snapshot_ok && state == State::Ready { 0 } else { 1 }
            }
            "#,
            Settings::default(),
        );
        assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
        let c = emit(&checked).unwrap();
        assert!(c.units[0].contains(" || "));
        assert!(!c.units[0].contains("memcmp("));
        let native = emit_cranelift(&checked, false, true).unwrap();
        let ir = native.code.ir.unwrap();
        assert!(ir.contains("brif"));
        assert!(ir.contains("fcmp eq"));
    }

    #[test]
    fn rejects_native_symbols_that_shadow_generated_identifiers() {
        let mut declarations: Vec<_> = ["v0", "t12", "hue_t1", "memcpy"]
            .into_iter()
            .map(|symbol| {
                format!(
                    "ffi export fn answer() -> i32 symbol: \"{symbol}\" {{ 42 }} fn main() {{}}"
                )
            })
            .collect();
        if cfg!(windows) {
            declarations.push(
                "trusted ffi fn answer() -> i32 symbol: \"__imp_GetCurrentProcessId\" effects: []; fn main() { answer(); }"
                    .into(),
            );
        }
        for source in declarations {
            let checked = check(&source, Settings::default());
            assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
            let diagnostics = [
                emit(&checked).err().unwrap(),
                emit_cranelift(&checked, false, false).err().unwrap(),
            ];
            for error in diagnostics {
                assert_eq!(error.code, "HUE-N003", "{source}: {error:?}");
                assert!(
                    error
                        .reason
                        .iter()
                        .any(|reason| reason.contains("runtime identifier")),
                    "{source}: {error:?}"
                );
            }
        }
    }

    #[test]
    fn shared_optimizer_eliminates_literal_aggregates_and_scalar_temporaries() {
        let checked = check(
            "struct Pair { left: i32, right: i32 }\n\
             fn main() -> i32 {\n\
                 let pair = Pair { left: 2, right: 7 };\n\
                 let copied = pair.right;\n\
                 let mut number = 100;\n\
                 number = copied + 5;\n\
                 number\n\
             }",
            Settings::default(),
        );
        let optimized = optimized_ir(&checked).unwrap();
        let main = &optimized[0];
        assert!(main.locals.is_empty(), "{:#?}", main.locals);
        assert!(main.blocks[0].instructions.is_empty());
        assert!(matches!(
            &main.blocks[0].end,
            Terminator::Return(Expr {
                kind: E::Int(12),
                ..
            })
        ));
    }

    #[test]
    fn discarded_assignment_keeps_effects_and_the_values_they_read() {
        let checked = check(
            "fn pick(flag: bool) -> i32 { if flag { 10 } else { 20 } }\n\
             fn set(out: &mut i32, value: i32) -> i32 { *out = value; 0 }\n\
             fn f(flag: bool, out: &mut i32) -> i32 {\n\
                 let mut x = pick(flag);\n\
                 x = set(out, x);\n\
                 x = 2;\n\
                 x\n\
             }\n\
             fn main() -> i32 { let mut out = 0; f(true, &mut out); out }",
            Settings::default(),
        );
        let optimized = optimized_ir(&checked).unwrap();
        let f = optimized.iter().find(|f| f.signature.name == "f").unwrap();
        assert!(f.blocks.iter().flat_map(|b| &b.instructions).any(|i| {
            matches!(
                i.kind,
                I::Live(
                    _,
                    Some(Expr {
                        kind: E::Call(0, ..),
                        ..
                    })
                )
            )
        }));
        assert!(f.blocks.iter().flat_map(|b| &b.instructions).any(|i| {
            matches!(
                i.kind,
                I::Eval(Expr {
                    kind: E::Call(1, ..),
                    ..
                })
            )
        }));
    }

    #[test]
    fn emits_concrete_runtime_closure_and_erases_proofs() {
        let checked = check(
            r#"
            use std::array::get;
            struct Sample { data: [i32; 3], }
            fn zero() -> usize { 0 }
            fn main() -> i32 {
                let sample = Sample { data: [1, 2, 3] };
                let known = #zero();
                #[assert(known == 0)]
                get(&sample.data, known)
            }
            "#,
            Settings::default(),
        );
        assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
        let native = emit(&checked).unwrap();
        assert_eq!(native.functions, 2);
        assert!(native.header.contains("*data; uint64_t len;"));
        assert!(native.units[0].contains(".data["));
        assert!(native.units[0].contains(".items[1] ="));
    }

    #[test]
    fn emits_raw_initialization_as_a_store_and_erases_conversion_proofs() {
        let source = r#"
            fn main() -> i32 {
                let mut slot: i32;
                let address = ^mut slot;
                #[assert(Uninitialized(address, 1))];
                init(address, 42);
                let writable = address.as_mut();
                let readable = address.as_ref();
                *writable = 23;
                #[assert(Initialized(address, 1))];
                *readable
            }
        "#;
        let checked = check(source, Settings::default());
        assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
        let c = emit(&checked).unwrap().units.remove(0);
        assert!(c.contains("*(v1) = ((int32_t)UINT64_C(42));"), "{c}");
        assert!(c.contains("v2 = v1;\n    v3 = v1;"), "{c}");

        let without_proofs = source
            .replace("#[assert(Uninitialized(address, 1))];", "")
            .replace("#[assert(Initialized(address, 1))];", "");
        let checked = check(&without_proofs, Settings::default());
        assert_eq!(emit(&checked).unwrap().units[0], c);
    }

    #[test]
    fn emits_independent_data_stack_regions_without_heap_operations() {
        let checked = check(
            r#"
            fn main() -> i32 {
                let mut left: [i32] = [10];
                let mut right: [u32] = [];
                left.push(20);
                right.push(30);
                let tail = left.pop() ?? 0;
                #[assert(right.len() == 1)];
                tail + left[0]
            }
            "#,
            Settings::default(),
        );
        assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
        let c = emit(&checked).unwrap().units.remove(0);
        assert!(c.contains("int32_t hue_data_stack_v"), "{c}");
        assert!(c.contains("uint32_t hue_data_stack_v"), "{c}");
        assert_eq!(c.contains("static int32_t hue_data_stack_v"), !checked.project.native_virtual_data_stacks());
        assert_eq!(c.contains("static uint32_t hue_data_stack_v"), !checked.project.native_virtual_data_stacks());
        assert!(!c.contains("malloc("), "{c}");
        assert!(!c.contains("realloc("), "{c}");
        assert!(!c.contains("free("), "{c}");
    }

    #[test]
    #[cfg(any(all(windows,target_arch="x86_64"),all(target_os="macos",target_arch="aarch64")))]
    fn large_hosted_data_stack_uses_lazy_pages_and_lexical_cleanup() {
        let checked = check(include_str!("../../../examples/virtual_data_stack/main.hue"), Settings::default());
        assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
        let native = emit(&checked).unwrap();
        let c = native.units.join("\n");
        assert!(c.contains("hue_ds_begin(") && c.contains("hue_ds_end("), "{c}");
        assert!(c.contains(".committed || hue_ds_prefix("), "{c}");
        assert!(!c.contains("hue_data_stack_v") && !c.contains("malloc("), "{c}");
        assert!(native.foreign_units.iter().any(|unit| unit.text.contains("MEM_RESERVE")));
    }

    #[test]
    fn emits_aligned_data_stack_records_with_views_that_survive_append() {
        let checked = check(
            r#"
            #[align(16)]
            struct Vertex { x: i32, y: i32 }

            fn main() -> i32 {
                let mut vertices: [Vertex] = [Vertex { x: 11, y: 7 }];
                let first = vertices[0..1];
                vertices.push(Vertex { x: 21, y: 6 });
                first[0].x = 31;
                vertices[0].x
            }
            "#,
            Settings::default(),
        );
        assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
        let native = emit(&checked).unwrap();
        assert!(native.header.contains("_Alignas(16) int32_t"));
        assert!(native.units[0].contains("hue_data_stack_v"));
        assert!(native.units[0].contains(".data[(v"));
        assert!(!native.units[0].contains("realloc("));
    }

    #[test]
    fn c_data_stack_try_push_evaluates_the_candidate_before_capacity_check() {
        let mut c = String::new();
        let mut types = Types::default();
        let mut work = Work::default();
        let mut body = Body {
            out: &mut c,
            types: &mut types,
            work: &mut work,
            trait_tables: &BTreeMap::new(),
            temporary: 0,
            allocator: crate::ir::AllocatorMode::Heap,
            slot_layout: None,
            promoted_tables: BTreeSet::new(),
        };
        let array = Expr {
            kind: E::Local(0),
            ty: Type::DataArray(Box::new(Type::I32), 4),
            span: Span::default(),
        };
        let candidate = Expr {
            kind: E::Call(1, vec![], crate::syntax::AllocationEffect::Free, vec![]),
            ty: Type::I32,
            span: Span::default(),
        };
        assert_eq!(body.data_push(&array, &candidate, true).unwrap(), "t2");
        let evaluated = c.find("hue_f1()").unwrap();
        let checked = c.find("(v0).len < UINT64_C(4)").unwrap();
        let stored = c.find("(v0).data[(v0).len] = t1;").unwrap();
        assert_eq!(c.matches("hue_f1()").count(), 1);
        assert!(evaluated < checked && checked < stored, "{c}");
    }

    #[test]
    fn rejects_preconditioned_entry_and_reached_allocation_assumptions() {
        let checked = check("fn main() -> i32 req: [false] { 0 }", Settings::default());
        assert_eq!(emit(&checked).err().unwrap().code, "HUE-N001");

        let checked = check(
            "@fn alloc() -> @i32 { @9 } @fn main() -> i32 { let owner = alloc@(); *owner }",
            Settings {
                assume_allocation_success: true,
            },
        );
        assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
        assert_eq!(emit(&checked).err().unwrap().code, "HUE-N002");
    }

    #[test]
    fn rejects_checker_errors_before_native_output() {
        let checked = check(
            r#"
            fn lookup(items: &[i32], i: usize) -> i32 req: [i <= items.len()] { items[i] }
            fn main() -> i32 { let items = [42]; lookup(&items, 0) }
            "#,
            Settings::default(),
        );
        assert!(
            checked
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == "HUE-M001")
        );
        assert_eq!(emit(&checked).err().unwrap().code, "HUE-M001");

        let checked = check("fn main() -> i32 { 1 / 0 }", Settings::default());
        assert_eq!(emit(&checked).err().unwrap().code, "HUE-M007");
    }

    #[test]
    fn keeps_storage_snapshots_across_effectful_operands() {
        let checked = check(
            r#"
            fn change(target: &mut i32) -> i32 { *target = 32; 3 }
            fn take(first: i32, second: i32) -> i32 { first }
            fn main() -> i32 {
                let mut position = 0;
                let raw = ^mut position;
                *raw += change(&mut position);
                take(*raw, change(&mut position))
            }
            "#,
            Settings::default(),
        );
        assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
        let native = emit(&checked).unwrap();
        let c = &native.units[0];
        let before_update = c.find("int32_t t1 = *t0;").unwrap();
        let rhs_call = c.find("int32_t t2 = hue_f0(&(v0));").unwrap();
        let write = c.find("*t0 = t1 + t2;").unwrap();
        let first_arg = c.find("int32_t t3 = (*(v1));").unwrap();
        let second_arg = c.find("int32_t t4 = hue_f0(&(v0));").unwrap();
        let call = c.find("hue_f1(t3, t4)").unwrap();
        assert!(before_update < rhs_call && rhs_call < write);
        assert!(first_arg < second_arg && second_arg < call);
    }

    #[test]
    fn captures_subslice_base_and_start_before_evaluating_effectful_end() {
        let mut c = String::new();
        let mut types = Types::default();
        let mut work = Work::default();
        let mut body = Body {
            out: &mut c,
            types: &mut types,
            work: &mut work,
            trait_tables: &BTreeMap::new(),
            temporary: 0,
            allocator: crate::ir::AllocatorMode::Heap,
            slot_layout: None,
            promoted_tables: BTreeSet::new(),
        };
        let ty = Type::Ptr {
            mutable: true,
            inner: Box::new(Type::Slice(Box::new(Type::I32))),
        };
        let expr = |kind, ty| Expr {
            kind,
            ty,
            span: Span::default(),
        };
        let view = expr(
            E::Subslice {
                base: Box::new(expr(E::Local(0), ty.clone())),
                start: Box::new(expr(E::Local(1), Type::USIZE)),
                end: Box::new(expr(
                    E::Call(1, vec![], crate::syntax::AllocationEffect::Free, vec![]),
                    Type::USIZE,
                )),
            },
            ty,
        );
        assert_eq!(body.value(&view).unwrap(), "t3");
        let base = c.find("t0 = v0;").unwrap();
        let start = c.find("t1 = v1;").unwrap();
        let end = c.find("t2 = hue_f1();").unwrap();
        let view = c
            .find("t3 = { ((t1) == 0 ? ((t0).data) : ((t0).data) + (t1)), (t2) - (t1) };")
            .unwrap();
        assert!(base < start && start < end && end < view);
    }

    #[test]
    fn c_growth_evaluates_the_candidate_before_publishing_storage_or_length() {
        let mut c = String::new();
        let mut types = Types::default();
        let mut work = Work::default();
        let mut body = Body {
            out: &mut c,
            types: &mut types,
            work: &mut work,
            trait_tables: &BTreeMap::new(),
            temporary: 0,
            allocator: crate::ir::AllocatorMode::Heap,
            slot_layout: None,
            promoted_tables: BTreeSet::new(),
        };
        let array = Expr {
            kind: E::Local(0),
            ty: Type::HeapArray(Box::new(Type::I32)),
            span: Span::default(),
        };
        let candidate = Expr {
            kind: E::Call(1, vec![], crate::syntax::AllocationEffect::Free, vec![]),
            ty: Type::I32,
            span: Span::default(),
        };
        assert_eq!(body.try_push(&array, &candidate, false).unwrap(), "t2");
        let evaluated = c.find("hue_f1()").unwrap();
        let resize = c.find("realloc((v0).data").unwrap();
        let checked = c.find("if (t4 != NULL)").unwrap();
        let published = c.find("(v0).data = t4;").unwrap();
        let stored = c.find("(v0).data[(v0).len] = t1;").unwrap();
        let initialized = c.find("++(v0).len;").unwrap();
        assert_eq!(c.matches("hue_f1()").count(), 1);
        assert!(
            evaluated < resize
                && resize < checked
                && checked < published
                && published < stored
                && stored < initialized
        );
    }

    #[test]
    fn c_inline_trait_uses_an_active_typed_union_member_without_heap_storage() {
        let checked = check(
            r#"
            trait Score { fn score(self: &Self) -> i32; }
            #[align(16)] struct Tile { points: i32 }
            impl Score for Tile { fn score(self: &Tile) -> i32 { (*self).points } }
            fn main() -> i32 {
                let tile: Score = Tile { points: 7 };
                let moved = tile;
                moved.score()
            }
            "#,
            Settings::default(),
        );
        assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
        let native = emit(&checked).unwrap();
        assert!(
            native
                .header
                .contains("_Alignas(16) union { uint8_t padding[16];")
                && native.header.contains("sizeof(hue_trait_inline) == 32")
        );
        assert!(native.units[0].contains(".payload = {.v0 ="));
        assert!(
            !native.units[0].contains("malloc(")
                && !native.units[0].contains("realloc(")
                && !native.units[0].contains("free(")
        );
    }

    #[test]
    fn partitions_whole_definitions_in_order_and_respects_the_limit() {
        let count = FUNCTIONS_PER_UNIT * 8 + 1;
        let mut definitions = String::new();
        let mut starts = Vec::new();
        for id in 0..count {
            starts.push(definitions.len());
            writeln!(definitions, "int f{id}(void) {{ return {id}; }}").unwrap();
        }

        for max_units in [1, 2, MAX_UNITS, MAX_UNITS + 1] {
            let units = split_units(definitions.clone(), &starts, max_units);
            assert_eq!(units.len(), max_units.min(MAX_UNITS));
            assert_eq!(units.concat(), definitions);
            for unit in units {
                let functions = unit.lines().count();
                assert!(
                    functions == count / max_units.min(MAX_UNITS)
                        || functions == count.div_ceil(max_units.min(MAX_UNITS))
                );
                assert!(unit.starts_with("int f") && unit.ends_with("}\n"));
            }
        }
    }

    #[test]
    fn separates_trusted_source_and_maps_wrappers_to_hue_locations() {
        let source = format!(
            "#[c_abi({})]\n{}",
            if cfg!(windows) { "win64" } else { "sysv64" },
            r#"
trusted C {
    #include <stdint.h>
    static int32_t plus_four(int32_t value) { return value + 4; }
}
fn main() -> i32 {
    let amount: i32 = 11;
    return trusted C(amount) -> i32
        ens: [result == 15]
        effects: []
    {
        return plus_four(amount);
    };
}
"#
        );
        let checked = check(&source, Settings::default());
        assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
        let native = emit(&checked).unwrap();
        let [bridge] = native.foreign_units.as_slice() else {
            panic!("one independent C unit expected");
        };
        assert!(bridge.text.contains("#line ") && bridge.text.contains(".hue\""));
        assert!(
            bridge.text.contains("int32_t amount) {")
                && bridge.text.contains("return plus_four(amount);")
        );
        assert!(native.header.contains("hue_c_") && native.units[0].contains("hue_c_"));
        assert!(!native.header.contains("plus_four") && !native.units[0].contains("plus_four"));
    }

    #[test]
    fn emits_opaque_c_pointers_without_a_pointee_layout() {
        let mut types = Types::default();
        let span = Span::new(0, 0, 0);
        let opaque = Type::COpaque {
            tag: "Frame".into(),
            is_union: false,
            header: std::path::PathBuf::from("fixture.h").into(),
            file: 0,
        };
        for (mutable, expected) in [(true, "struct Frame *"), (false, "struct Frame const *")] {
            let pointer = Type::RawPtr {
                mutable,
                inner: Box::new(opaque.clone()),
            };
            assert_eq!(types.c_type(&pointer, span).unwrap(), expected);
            assert_eq!(types.name(&pointer, span).unwrap(), expected);
        }
        assert_eq!(types.declarations, "struct Frame;\n");
        assert!(types.c_type(&opaque, span).is_err());
        assert!(types.name(&opaque, span).is_err());
    }

    #[test]
    fn emits_c_record_field_names_and_checks_layout() {
        let source = format!(
            "#[c_abi({})]\n{}",
            if cfg!(windows) { "win64" } else { "sysv64" },
            r#"
#[abi(C)]
struct Pixel {
    channels: [u8; 4],
    flag: u32,
}
fn main() -> i32 {
    let mut pixel = Pixel { channels: [0, 0, 0, 0], flag: 3 };
    let p = &mut pixel;
    trusted C(p) effects: [Write(p)] {
        p->channels[2] = 19;
        p->flag = 2;
    };
    if pixel.channels[2] == 19 { 0 } else { 1 }
}
"#
        );
        let checked = check(&source, Settings::default());
        assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
        let native = emit(&checked).unwrap();
        assert!(
            native
                .header
                .contains("struct Pixel { uint8_t channels[4]; uint32_t flag; };")
        );
        assert!(native.header.contains("sizeof(struct Pixel) == 8"));
        assert!(native.header.contains("_Alignof(struct Pixel) == 4"));
        assert!(native.header.contains("offsetof(struct Pixel, flag) == 4"));
        assert!(native.units[0].contains(".channels"));
        assert!(
            native.foreign_units[0]
                .text
                .contains("p->channels[2] = 19;")
        );
    }
}
