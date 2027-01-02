# Host builds

`hue build` checks the selected package and its dependencies, optimizes verified Hue IR, and emits code reached from the executable entry or the library's native exports. Hosted builds on x86-64 Windows and Linux default to Cranelift for development and release. Other hosts default to C. Explicit backend choices still take precedence. Firmware and the [experimental APE target](APE.md) select C internally. For ordinary builds, `--backend c` emits C11 and uses `-O0` in development or `-O2` with ordinary compiler inlining enabled for generated Hue units in release. Foreign and external SDK translation units retain their previous release flags (`-O2 -fno-inline`); the shared C object cache key was versioned. `--backend cranelift` emits a native object directly and uses Cranelift's `none` optimization level in development or `speed` in release. All four modes use the same verifier and Hue IR optimizer.

The entry file's `main` function must take no arguments and have no caller preconditions. A return of `()` maps to host status zero. An `i32` result becomes the host exit status according to the platform's process rules. Windows x64 uses the tools distributed inside the [portable package](PORTABLE_WINDOWS.md). On Unix, the default host C compiler and link driver is `cc`; `--cc` or `HUE_CC` can select another C11 toolchain.

## Install and update a complete local toolchain

A portable Hue distribution contains the compiler, its exact versioned std
snapshot, and the native tools/target packs supplied for that host. It is
independent of the Hue source checkout and of the per-user build cache.

```sh
hue toolchain install /path/to/extracted-portable-package
hue toolchain status
hue toolchain update /path/to/new-extracted-package
```

The default installed data root is `~/Library/Application Support/Hue` on
macOS, `%LOCALAPPDATA%/Hue` on Windows and `$XDG_DATA_HOME/hue` (or
`~/.local/share/hue`) on Linux. Use an absolute `--data-root DIR` on each
command to place the installation on another volume. Install/update verify
the complete local package, require its compiler/std identity and host
match, run a fresh native C smoke test without a source checkout, and
activate only a verified version. Previous versions remain available;
reinstalling an identical package reuses its existing payload. Updating
to an explicitly selected older complete package also works.

Add the reported managed `bin` directory to PATH yourself if desired
(`hue` on Unix, `hue.cmd` on Windows). Hue does not modify PATH or an
existing unrelated command. The managed command switches compiler, std,
and bundled tools together. The build cache stays in the separate
[per-user cache](BUILD_CACHE.md), including if the installation data path
changes. Windows requires the distributed LLVM/MinGW C tools; macOS
uses the locally installed Apple C compiler and SDK. No proprietary SDK
is downloaded or copied into the installed package.

Install only a local package you trust: its byte inventory is checked
for integrity, but local installation is not a code-signing or remote
authenticity service. This command does not contact a download service.

## C and C++ SDK projects

Use [external toolchain targets](EXTERNAL_TARGETS.md) for hosted x86-64
projects with their own compiler, C++ adapters, platform modules, startup
objects or linker. Run `hue build examples/vendor_sdk --target examples/vendor_sdk/windows-hue.toml`
for the [mock project](../examples/vendor_sdk/). The external C pipeline writes
`<output>.hue/hue_bridge.h` automatically. On supported native C or Cranelift
executable builds, request the same interface with `--emit-header`.

## One executable for Windows and Linux

Run [`hue bundle`](APE.md) in a supported x86-64 command-line project to
produce one native `.com` file. The optional compiler SDK is only needed
to build this target. A terminal prompts before installation; batch builds
must explicitly pass `--install-ape` when the SDK is missing.

## Direct native output

Both backends pass [UTF-8 views](STANDARD_LIBRARY.md#utf-8-views) as an address and a byte count. They lower validation, inline buffers and static lookup without a heap. Hosted `@String` and `HashMap<V>` descriptors each use three words. Both backends link compiler-supplied C helpers for the corresponding storage operations when needed. Freestanding static maps omit allocating conversion.

Borrowed `&Trait` descriptors, read-only descriptor slices, inline `Trait` values and local `@Trait` owners lower on both backends. The optimizer resolves supported forwarding calls directly when the constructed witness is known. Dynamic calls select an immutable witness-table entry. The C backend uses an adapter with the erased receiver ABI. Moving a local erased owner transfers the original data address. Cleanup releases it through the existing hosted allocator path. [Representation and proof rules](TRAIT_COLLECTIONS.md)

Local growable arrays lower to an address, initialized length and capacity. An empty array starts with all three fields zero. `try_push@` uses spare capacity or computes a checked allocation size and calls the hosted `realloc`. The new backing and length become visible only on success. Inline trait elements use 32-byte, 16-byte-aligned slots with a payload and witness. The array uses one backing allocation at a time. An array of borrowed descriptors stores 16-byte handles. An array of erased heap owners releases each owned payload before freeing the backing. [Growable shapes example](../examples/growable_shapes/README.md)

Use `--locked` to check the project graph against its committed `hue.lock` before building. From a project directory, `hue build` selects the default package. Native executables go in `.output/dev` or `.output/release` at the project root; `hue run` builds and runs the same file. Libraries, firmware, and APE bundles retain their existing `target/hue` paths. `--out FILE` and the manifest's `target_dir` override still work. `hue build --all` builds the project members in dependency order. Native library targets emit `libNAME.a` with the package's `ffi export` symbols. Consumers of ordinary Hue exports compile the dependency's source with their own build. C imports resolve beside the declaring Hue module and follow the ordinary ABI and foreign trust policy. [Project settings](PACKAGES.md)

```powershell
hue ir examples/native_proofs
hue ir examples/native_proofs --optimized
hue ir examples/native_proofs --cranelift --release
hue build examples/native_proofs --backend cranelift --out proofs.exe --timings --json
hue build examples/c_imports --backend cranelift --out opacity.exe
```

The direct backend targets Windows x64 and Linux x86-64. On Windows, Cranelift writes a PE/COFF object and the driver invokes the bundled LLD with the packaged C startup objects and libraries. Pure Hue builds write no C source and launch no Clang process. Mixed builds compile the foreign units with Clang and link them with the direct object. Linux linking uses the host C driver. Module and foreign-interface trust policies apply to both backends.

Native emission follows calls, reachable static reads, callbacks and required trait witnesses from the verified entry and native FFI exports. For an explicit hosted executable DCE benchmark, `--retain-unused-verified` additionally emits eligible independently verified, monomorphic, ordinary functions with closed runtime layouts, including eligible loaded std functions. It does not invent instantiations of open generics, permit unavailable/trusted/foreign-only code, or disable verifier, local/CFG optimizations or native linker elimination. Compare `--timings --json` phase times and emitted function count against the same build without the flag; this is a conservative whole-function retention benchmark, not an executable containing every possible std instantiation. Proof-only code and proven infeasible edges add no dependencies. Generic calls share a body when their type arguments occur only in proofs or in an exact variant's parent identity. Payload types, private calling conventions, cleanup and calls whose dispatch depends on a type remain part of specialization. Small immutable scalar statics can become immediates because Hue exposes only their values. [Native size audit](../benchmarks/NATIVE_SIZE.md)

Cranelift uses SSA for scalar locals and two SSA values for a slice address and length. Aggregate value arguments use caller-owned copies in the private Hue ABI. Other stack slots provide address identity or hold aggregates. Raw pointers and references use the same address representation, with permission and lifetime checked before emission. Lowering assigns no exclusive-pointer or disjoint-memory assumptions to Hue references.

Reachable scalar statics lower to one initialized native data symbol per declaration. Cranelift uses aligned object data with zero-fill storage for mutable zero initializers. The C backend uses private file-scope data in a single translation unit and emits one definition with matching declarations when the build splits across units. Sequential mutable accesses use ordinary loads and stores. The verifier tracks static effects, and the native program performs no locking or proof bookkeeping for those accesses. [Static storage example](../examples/static_storage/)

The shared optimizer uses independently proven CFG edges, keeps effectful condition evaluation, and removes unreachable bodies. It folds local scalar constants and copies, promotes eligible scalar references and aggregates, removes dead local stores while retaining effectful right-hand sides, and specializes supported generic calls by verified type arguments. Proven spare-capacity appends lower directly to the slot store and length update. It erases proof instructions and Copy-only lifetime markers and preserves cleanup that requires destruction. The `lookup` guard in the proof example remains because the caller can supply an arbitrary index. The identical guard in `get` is removed because its precondition already establishes it. [Memory verification and optimization](MEMORY_OPTIMIZATION.md) · [Proof example](../examples/native_proofs/main.hue)

Direct native output supports checked integer and Boolean operations, basic control flow, concrete records and fixed arrays, slices, Copy options, direct and resolved indirect calls, raw initialization and verified pointer conversions. It supports the checked C ABI subset, including scalar arguments and results, thin pointers and supported aggregates. Win64 handles register-sized records and larger records passed indirectly. SysV foreign aggregates are limited to a single integer-class eightbyte. Hosted scalar and self-contained fixed-aggregate owners created by `try_alloc@` lower on both backends, including transfer and cleanup. Scoped provider selection specializes direct calls and adds no runtime provider field. Supported record layouts share exact offsets between backends. Supported Hue `ffi export fn` definitions are available as native symbols, including the checked scalar and whole-object raw-pointer subsets. Named static fixed-slot policies support fallible owning allocation and growth within their layout limits. Nested Hue records can transfer supported heap owners, including boxes, growable strings, maps and their optional forms. Cleanup walks initialized fields in reverse declaration order. Moves clear the previous release obligations. The nullable-pointer representation of optional boxes is unchanged. Individual field moves, runtime-created owning providers and custom destructors remain unsupported. General alias-derived SIMD and liveness analysis remain future work.

Native timing JSON includes `optimize_ms`, `lower_ms`, `machine_codegen_ms`, `object_ms`, `c_compile_ms`, and `link_ms`. `emit_ms` covers the remaining emitter work, including C source generation when the build uses it. `c_compile_invocations` counts C compile and preprocess launches. The C backend's existing `codegen_ms` field includes its staged compilation work. [Measured phase timings](../benchmarks/CRANELIFT.md)

## Overlapping byte moves

Hosted Cranelift release builds can lower independently verified
`std::clone::copy_within<u8>` to the platform's `memmove`. Check the larger
start against the length, and the count against the shorter suffix.
Reject bad ranges before computing pointers, even when the count is zero.
Skip empty and identity moves. No alias-separation premise is required.

This is a backend dependency like the compiler's existing memory-copy
intrinsics. The proof applies to the Hue function. The lowering, ABI and
platform routine remain part of the trusted implementation. Inspect
`hue ir PROJECT --cranelift --release` for `%Memmove` inside this specific
body. Other functions can independently need the same runtime routine.

The [matcher](../crates/huec/src/native/cranelift/range_copy.rs) checks
the module, specialization, signature and proof status. A pinned digest
of the reviewed clone module, normalized for CRLF, also prevents a changed
implementation from silently receiving the old lowering across compiler
rebuilds. Review any source change before updating that digest. A mismatch,
other element type, dev profile or same-named user function retains typed
code. The C backend uses ordinary C optimization. See
[measurements](../benchmarks/systems/REPORT.md#overlapping-byte-moves).

## Bounded native backing

C and Cranelift reserve independent aligned data-stack storage for reachable function-local `[T]` bindings. Use `hue check PROJECT --memory --json` to inspect source reservations, including in a freestanding check. [Lifetime, reentry and native rules](DATA_STACKS.md)

## Linker selection

Windows x64 uses the bundled LLD by default. To select a different linker, pass its executable path. Relative paths start in the directory where you run Hue. The linker must accept GNU-style arguments, Windows x64 PE/COFF objects, and the bundled runtime libraries. Tested with another LLD release. GNU Binutils `ld` 2.46 fails to resolve startup symbols in the bundled runtime.

```powershell
hue build examples/native --out example.exe --linker 'C:\Tools\LLVM\bin\ld.lld.exe'
```

On Unix, `--linker lld` or `--linker mold` selects a linker name through the host C compiler. The name must be supported by that compiler. Use `--cc clang --linker /absolute/path/to/ld.lld` to select a linker by file path through Clang. Each choice applies to the link step. `--json` reports the selection in `native.linker`.

## Executable size and debug artifacts

Windows and Linux links discard eligible unused sections. Release links also strip symbols and debug metadata. Use `--debug-artifact FILE` with `--release` to keep a matching, unstripped image for address-to-symbol diagnosis. That option runs a second link. Hue does not emit native source line tables yet.

Use `--link-map FILE` to retain attribution for a shipped binary, including named ranges and linked object or archive members. Set output, debug and map paths on the same volume for staged publication.

```powershell
hue build examples/variant_methods --backend cranelift --release --out example.exe --link-map example.map --debug-artifact example.debug
hue size example.exe --map example.map --top 12
hue size example.exe --map example.map --compare previous.exe --compare-map previous.map --json
```

`hue size` reads PE and ELF files. File totals include headers, alignment padding, embedded symbols, debug data and imports. Virtual section sizes describe mapped storage. Imported DLLs and shared libraries are listed without adding their separate files to the executable total. Use a matching map to attribute stripped code and data. A PE symbol with no recorded length can give an estimated span through the next named address.

## Native lowering

The implemented subset includes integer and Boolean arithmetic, basic control flow, scalar character values, Copy options, concrete records, inline arrays, borrowed slices, known typed pointers and direct calls. The emitter preserves sequencing for arguments, aggregate construction, compound stores and lazy operands. Already resolved scoped trait witnesses work as direct calls. Compile-time expressions must have folded and proof directives were checked in the frontend. Emitted array accesses, dereferences and option extractions have no extra runtime verification check.

Inline range views lower to a plain pointer and length. The emitter uses ordinary C pointers for overlapping writable views and preserves the order of accesses through them. The optimized overlap benchmark erases the view descriptors and emits the same native kernel as equivalent C and raw-pointer Rust. [Benchmark and disassembly](../benchmarks/view_aliases/README.md)

Verified `as_ref()` and `as_mut()` conversions use the raw operand's C pointer. `init` emits a typed store and evaluates its address before its value. Both use the ordinary typed layout and aliasing model. Proof predicates and initialization-state facts have no runtime representation.

A verified branch outcome can replace a conditional edge with a direct jump in both profiles. Hue retains evaluation when the condition may call a function or change state. An unknown runtime guard remains a conditional. Permissions, ghost bindings and structural cost bounds add no runtime instructions. Alignment metadata, alias-directed SIMD and further block elimination remain future backend work.

Native compilation rejects infallible heap allocation and growth, general shared ownership, built-in slot maps, unsupported generic or indirect calls, and allocation-success assumptions. A verified thread-confined shared subset lowers to fallible unique allocation and payload borrows. Some constructs in a statically infeasible branch can still be rejected if the emitter sees them in the CFG. The ordinary C path targets a hosted 64-bit C11 environment. The [separate firmware path](#freestanding-firmware-x86_64-qemu) emits a limited freestanding subset. Hue's size and integer checks are also enforced in the generated translation unit. Windows executables produced by the portable package run with the Windows system libraries. The verifier establishes obligations in Hue and records the foreign contracts that verification depends on. [Shared ownership elision](SHARED_ELISION.md)

## Building with C

In hosted builds, `trusted C` and `trusted ffi` use the current host x64 toolchain. Hue checks their interfaces, compiles C sources as needed, and links the selected native symbols. `ffi from "user32.dll"` selects the Windows system DLL. `ffi export fn` gives a verified Hue definition native symbol visibility independently of its ABI or Hue visibility. C compiler errors use `HUE-B006` with the original Hue or C location when the compiler reports one. For captures, layouts and supported types, see [native interoperability](FFI.md).

Successful C compilation currently leaves compiler warnings unreported. Explicit link libraries are passed in canonical name order. Linker archive groups and order-sensitive library lists are outside this build interface.

Inline blocks and file-scope C from a Hue module share one generated C translation unit for that module. The unit includes that module's `.h` imports. A `.c` import is compiled separately and deduplicated by canonical path. Use `#[link(static("name"))]` or `#[link(dynamic("name"))]` at the project root to request a library. The selected library and any runtime dynamic dependencies must be available on the host. Root target selectors may contain link directives, for example `#[target(MacOS)] #[link(dynamic("Metal.framework"))]` or a Windows-only static library. Only links for the selected target are resolved, still subject to the ordinary duplicate-name and trust checks. Feature selectors and non-root modules cannot declare project links.

Keep project C configuration in the entry file.

```hue
#[c_include("vendor/include")]
#[c_define("IMAGE_USE_SIMD=0")]
#[c_library_path("vendor/lib")]
#[link(static("image"))]
```

Repeat the directives for more directories or macros. Relative paths start at the entry file's directory. Hue preserves include search order and coalesces repeated directories. Conflicting definitions of a project macro report both source locations. Include directories and definitions apply to header analysis and foreign C compilation. Library search directories apply to native linking. On stock macOS, a named static library resolves the first matching regular `libNAME.a` archive in the declared library-directory order (project directories before CLI additions). A malformed first archive is an error; a same-name dylib is never selected for a static request. Supply `#[c_library_path(...)]` or `--c-library-path` rather than relying on implicit system search. The complete archive path is passed to the native linker, which selects only required members. An explicit absolute static archive path remains supported.

Use repeatable `--c-include DIRECTORY`, `--c-define NAME[=VALUE]` and `--c-library-path DIRECTORY` for invocation-specific additions. Hue passes these after the project options, so a CLI macro definition takes precedence over its project value. The selected ABI and build profile govern C target and optimization settings.

```powershell
hue build examples/inline_c --out inline-c.exe --timings --json
hue build examples/inline_c --out inline-c.exe --allow-trusted-c pkg::main
```

## Trusted C policy

Use `--deny-trusted-c` to reject C imports, link directives, file-scope C, trusted external declarations and typed inline C blocks, including those in unreachable code. Repeat `--allow-trusted-c MODULE` to allow exact module names under that same deny-by-default policy. For example, `--allow-trusted-c pkg::image` approves that module, and `pkg::image::detail` needs its own approval. `hue build --json` lists `trusted_c` sites with their modules and locations.

Add `--allow-c-interface pkg::image::image_width` to restrict explicit trusted external declarations to a list of exact Hue names. Repeat it for more interfaces. This check is independent of the module allowlist for C source, headers, linking and inline code. An allowed symbol cannot constrain what C code does inside a translation unit. `trusted_c_interfaces` reports each explicit declaration reviewed by the policy.

## Foreign C object cache

For cross-project caching, including generated C units and complete Cranelift objects, see [centralized build cache](BUILD_CACHE.md).

On Windows with the bundled toolchain, opt in with `--c-cache`. The build workspace's `.hue-native/c-objects` cache holds up to 64 entries and 32 MiB. It keys foreign objects by their exact preprocessed input, toolchain contents, target and optimization profile, and checks object integrity before reuse. Editing a source or included header invalidates objects whose preprocessed input changes. `--clean` bypasses C object reuse. Output JSON includes `native.c_units` and `native.c_cache_hits`. Small inputs may compile faster on the ordinary path because lookup runs preprocessing and checks the toolchain identity. On Apple Silicon, `--c-cache` and `[build] c_cache = true` are also accepted by the hosted C driver. They use the existing identified per-user/shared C object cache when a supported stock toolchain and the eligibility threshold are met; they do not force reuse for unsupported or small workloads. `--clean` still bypasses all object-cache reuse.

## Output ownership

The requested output path is explicit. Build again with the same path to replace it after successful compilation and linking. Choose different paths to keep multiple exported binaries. A failed check, emission, compilation or link preserves the previous output.

For an explicit `--out`, the output's parent directory must exist. Hue creates the default `.output` directory when needed. With no `hue.toml`, `hue build file.hue` and `hue run file.hue` put the executable in `.output/dev` or `.output/release` next to the file. For a manifest-less directory, `.output` is relative to that directory, and Hue names the executable after its entry file. It contains a marked `.hue-native` scratch directory. Small builds use one generated C translation unit. Larger builds can split generated C across up to eight units for a target. The overall job budget defaults to the available logical CPUs and also covers parallel package builds and compilation of foreign C units. Use `--jobs 1` to limit a build to one job.

Each build uses a uniquely named staging directory for the header, units, objects and executable. Hue removes it when the build ends and reclaims interrupted staging directories when their output is built again. Default project outputs have individual locks, so different packages can build in the same profile directory. Explicit output paths take an exclusive workspace lock. Concurrent writers to the same output receive a busy error. Installed Hue automatically uses the [per-user cache](BUILD_CACHE.md) for supported native objects.

## Proof storage

Use `--proof-cache FILE` to select a local snapshot instead of the installed per-user cache. The cache is a trusted local compiler artifact. The default cap for one committed snapshot is 16 MiB. Use `--proof-cache-budget BYTES` to lower it. Admission is deterministic, using the current function index, and rebuilding a snapshot drops obsolete proofs. A zero budget clears the committed snapshot when Hue reaches verification. Atomic writes may temporarily hold a second bounded snapshot. Explicitly choosing multiple cache files creates separate budgets.

`hue cache stats FILE --json` reports recognized entries and committed bytes. `hue cache prune FILE` removes a recognized snapshot and clears any staging payload, without deleting another writer's active files or unrelated files. A small lock marker remains. `--clean` skips proof storage entirely. `--timings --json` reports phase times, cache hits, storage budget, retained bytes and entries skipped for size. A proof hit can save verification effort but every native build generates and links the executable from the current typed program.

## Reproduce

```powershell
hue build examples/native --out example.exe --timings
hue build examples/native --out example.exe --release --proof-cache example.proof --proof-cache-budget 65536
hue cache stats example.proof
hue cache prune example.proof
```

See the [benchmark recipe](../benchmarks/README.md#clean-native-builds) for compilation cost and the edit-cycle storage check.

## Freestanding firmware: x86_64-qemu

Select the built-in BIOS Multiboot recipe in `hue.toml`:

```toml
[build]
preset = "embedded"
target = "x86_64-qemu"
```

`hue build` writes `target/hue/dev/<package>.bin` by default. Use `--out
FILE.bin` to choose the path or `--release` for the release profile. The
target implies the freestanding environment and requires a C backend
executable. The embedded preset forbids heap use by default.

A named fixed-slot allocator can back growable text, string-key maps and
explicit static map conversion without a host allocator. In an embedded
manifest, set `heap = "allow"` under `[build]` to permit these allocation
requests. The [slot-backed firmware example](../examples/hash_map/slot_firmware.hue)
uses three 64-byte slots and reuses space released by the converted map.

```console
hue build examples/hash_map/slot_firmware.hue --firmware x86_64-qemu --out slot-firmware.bin --release
```

The explicit CLI form remains available: `hue build --firmware
x86_64-qemu --out firmware.bin`. For an input without a manifest target,
that form still requires a freestanding environment in the manifest or a
source directive. Both selection forms use `sysv64` (LP64), so `std::ffi::CLong`
is 8 bytes even when Hue runs on Windows. An incompatible source `#[c_abi]`
is rejected. The toolchain uses bundled Clang and LLD on Windows or Clang and
LLD on PATH elsewhere. It supplies startup code and byte-memory
primitives, maps the initial 2 MiB, initializes the stack and BSS, calls Hue
main and reports its status on the serial port. No C runtime, OS, or external
libraries are linked. Reached foreign code and native library inputs are
rejected; an unresolved runtime dependency is a linker error.

For temporary storage, use [caller-owned bytes or an inline arena](MANUAL_STORAGE.md).
If a reached allocation reports `HUE-M013`, remove the heap request or select
an appropriate [provider](ALLOCATOR_SELECTION.md). `Refuse` makes new requests
fail, so handle `None` or `false`. Firmware emits no hosted heap calls for
empty arrays or refused requests. A named fixed-slot provider still releases
each owner to its issuing pool, including inside a `Refuse` scope.

To check bounded storage from the repository root, run
`hue build tests/pass/std_freestanding_scratch.hue --firmware x86_64-qemu --out edges.bin`.
Use `edges.bin` as the kernel in the [QEMU command](../examples/firmware_qemu/README.md).
Expect `HUE BOOT OK` on the serial port and exit code 1 with the debug-exit device.
The driver checks that the entry address follows the 32-byte Multiboot header
and lies within the file-backed part of the image before publishing it.

This first target is for QEMU, not arbitrary hardware. There is no interrupt
support, automatic stack sizing or Cranelift firmware backend. The image
loads at 1 MiB, and the linker rejects static layouts that end beyond the
2 MiB mapping. The build prints the image file size, the total mapped RAM
span occupied by the image (including padding, zero-initialized data and
page tables), and the reserved 64 KiB stack. The JSON `memory` report also
breaks out the non-stack portion. A stack reservation is not a proof of
peak usage; the reported peak stack is unknown. These are not physical
flash or device RAM measurements. See the
[example and emulator command](../examples/firmware_qemu/README.md).
