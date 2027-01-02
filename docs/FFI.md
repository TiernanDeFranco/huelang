# Native interoperability

See [automatic bindings, C++ bridges and external targets](EXTERNAL_TARGETS.md) for mixed executables and [building and distributing `.huelib` libraries](HUELIB.md) for `ffi export`, generated C11 headers, host linking and portable loading.

`ffi` declares a native interface. A signature ending in `;` imports a symbol. A body defines a Hue function with an ABI-checked signature. Hue verifies the body and its contracts. The verifier checks each imported call against an explicit trusted interface.

Hue has no `unsafe fn` or `unsafe { ... }` escape hatch. Use `trusted ffi` for a reviewed foreign interface or `trusted C` for embedded C. Hue still checks the caller's obligations at each boundary.

```hue
ffi fn cos(x: f64) -> f64;

ffi export fn ready(value: i32) -> i32 symbol: "hue_on_ready" {
    if value < 0 { 0 } else { value }
}
```

The default ABI is `C`. Use `abi: C` or `abi: System` after a function's result type or parameter list and before its contracts. Both select the target's native platform ABI in the supported x64 profiles and the external AArch64 ELF/AAPCS64 C profile. Use `symbol: "name"` in the same position to choose the linker name. Its default is the function name. A leading `pkg` or `pub` controls Hue module visibility. `ffi export fn` publishes a native linker symbol. `pub ffi export fn` exposes both interfaces. Ordinary `ffi fn` definitions can supply verified callbacks.

An executable export can call reviewed native functions. Its guarantees remain conditional on those contracts. Ordinary library exports still require independent verification. `hue build --emit-header` publishes the C11/C++17 interface in `<output>.hue/hue_bridge.h`. Use a checked wrapper for raw caller preconditions.

Native definitions accept scalar integers, floats, thin raw addresses, and pointer-free C-layout Copy records. Results are scalars, C-layout Copy records or void. C-layout records follow the target's C ABI. Cranelift supports the Windows x64 packed and indirect record conventions, and the single INTEGER register class for SysV x64 records. Other SysV by-value record classes require the C backend. AAPCS64 external C targets delegate record and register classification to the selected C compiler; generated size, alignment and field assertions still apply. Callbacks accept scalar or raw address arguments and scalar or void results.

## Explicit value conversions

Use `#[layout(C)]` (equivalently `#[abi(C)]`) on a record when its in-memory layout already **is** the interface. A `ScoreEntry { player: u32, score: i32 }` with that layout passes directly. No conversion trait or extra copy is required by Hue.

For a Hue type whose logical value differs from its C representation, `std::ffi::CRepr` defines an associated type `Repr`. Spell the boundary type as `CRepr<T>::Repr` and the conversion as `CRepr::<T>::to_c(value)` or `CRepr::<T>::from_c(raw)`. In these examples `T` stands for a concrete type. For an ordinary `ffi export fn` with a supported logical return type that needs conversion, Hue generates a separate entry point that calls the Hue function and applies `to_c`. The adapter must pass the native entry checks, including effect and precondition checks. Plain C-layout records stay direct. The original Hue function keeps its result type and contracts.

```hue
fn maybe<T: Copy>(present: u8, value: T) -> Option<T> {
    if present == 0 { None } else { Option::Some(value) }
}

ffi export fn encode_number(present: u8, n: i32) -> Option<i32> {
    maybe(present, n)
}

ffi export fn encode_unsigned(present: u8, n: u32) -> Option<u32> {
    maybe(present, n)
}
```

The generic helper specializes for each concrete type. C sees two native symbols with concrete result records, not a single polymorphic function. Neither export needs to import `CRepr` to use the automatic return path. For inbound values, conversion remains explicit. The application decides what to do when `from_c` rejects a tag or payload.

```hue
use std::ffi::CRepr;

ffi export fn classify(raw: CRepr<Option<i32>>::Repr) -> i32 {
    match CRepr::<Option<i32>>::from_c(raw) {
        Some(maybe) => match maybe {
            Some(_) => 1,  // Present, including a payload of zero.
            None => 0,     // Valid absence.
        },
        None => -1,        // Invalid input. The caller chooses the error policy.
    }
}
```

Here C receives a record with fields `uint8_t tag; int32_t item;` in that order. Use native alignment, not packed bytes. A tag of zero means absent; one means present. The other 254 values are invalid. `from_c` returns an **outer** option for validity and only decodes active fields. A valid absent value is `Some(None)`. All fields must be initialized on both sides; `inactive_c()` produces a filler representation and does not need a valid Hue value. No guarantee is made about padding bytes.

The conversion rules live in [ordinary Hue source](../std/src/ffi.hue). The compiler specializes each requested implementation, resolves the anonymous `CLayout { ... }` to a concrete C-layout record, then checks each generated function and layout. The following implementations ship today:

- `i8/i16/i32/i64`, `u8/u16/u32/u64`, `f32/f64`: identity. `isize` and `usize` follow the supported x64 integer aliases. These are fixed-width values, not a promise that C `long` is the same on every target.
- `bool`: a byte, strictly 0 or 1.
- `Option<T>`: `{ tag: u8, item: T::Repr }`.
- `std::result::Result<T, E>`: `{ tag: u8, value: T::Repr, error: E::Repr }`. Zero selects success and one selects failure. This is a record with two payload slots, not a union.
- `(A, B)`: `{ first: A::Repr, second: B::Repr }`.
- Fixed arrays of lengths 1 through 256: `{ items: [T::Repr; N] }`. The surrounding record preserves by-value array semantics in C. A single `impl<T; N>` specializes on the length. This form rejects zero and lengths above the current verification limit, and complex elements may exhaust a proof or expansion budget earlier.

Each child must have an implementation. A missing or overlapping implementation is a resolution error. These impls are unscoped; the standard CRepr protocol has one associated representation type. General Hue traits may declare multiple associated types before their methods. Generic implementations specialize on demand, not as general-purpose blanket trait bounds. Existing FFI layout checks still apply. There is no implicit transfer of an owner, map, string or slice. For call-scoped views, use the [slice and C string rules](#slice-buffers-and-c-strings).

When a projection fails, `hue check` keeps the primary diagnostic at the projection and can point to the failing child as a related location. For example, if `Missing` has no implementation, a function named `broken` returning `Option<Result<(i32, Missing), u32>>` reports `HUE-R009` with `CRepr field path: broken.return.item.value.second`. These are the selected layouts' actual field names. `[]` denotes an element type, not a particular index. The path stops at a type with no known representation. Implement `CRepr` for that type or change the boundary; the compiler does not infer a representation from its private fields.

`HUE-F002` identifies unsupported ABI values or layouts. Incoming data needs an explicit decoder, and owner storage needs a separate lifetime policy. `HUE-F020` means the export, including any selected encoder, did not meet the native entry checks. JSON reports use the existing `reason`, `help` and `related` fields.

The [round-trip example](../examples/ffi_crepr) includes a local `PlayerId` that rejects zero, nested results and tuples, and a separate C translation unit. It exercises valid absence independently from a malformed tag or payload.

## Raw memory at an export

An ordinary export accepts every ABI-valid argument. A raw address received this way is opaque. A callback can test whether it is null. Dereferencing it requires separately established provenance and access permission.

Mark an export with `trusted ffi export` when native callers must satisfy a memory contract.

```hue
trusted ffi export fn update_word(p: ^mut i32)
    req: [Writable(p, 1), Initialized(p, 1)]
{
    *p = 42;
}
```

Native callers must supply an address with the declared access authority and initialization, valid and aligned for the entire call. They are responsible for preventing conflicting concurrent accesses. Hue verifies the body under its explicit entry requirements and infers the actual read and write footprint. Ordinary Hue callers prove the same requirements and invalidate facts affected by writes. The supported forms cover one whole-object initialized read or write, initialization using `Uninitialized(p, 1)` with a proved `Initialized(p, 1)` postcondition, and two nonzero-sized initialized closed C-layout objects. The two-object form requires a complete readable/initialized or writable/initialized contract for each pointer and an explicit `Disjoint(a, 1, b, 1)` requirement. Hue callers must prove the separation; a native caller must establish it for the entire call, including callbacks. Either or both objects may be mutable. The two-object form does not support uninitialized outputs, pointer-bearing objects, arbitrary raw ranges, or a third raw object. See `examples/disjoint_native_objects`.

`hue verify --json` reports these assumptions under `native_caller_assumptions`. `--deny-trusted-c` also denies trusted caller interfaces. Exports require allocation-free bodies with no shared mutable statics or process-wide data-stack reentry. Raw pointer results and arbitrary multi-buffer or partially initialized export contracts remain future work. A trusted whole-object executable export may also invoke separately reviewed native interfaces with known memory footprints. Both the native caller entry assumptions and reached foreign contracts remain in the conditional audit; no local trust, unchecked access, allocation or unknown/static mutable footprints are admitted by this exception. In particular a native operation that may update the exported state must receive that tracked object with an explicit Write effect, invalidating prior facts. The rule does not make binary library exports conditional or prove the correctness of C implementations.

## Selecting a library

An FFI group takes an optional native library and one ABI default. Each declaration uses the group's ABI unless it supplies its own. `trusted` on the group supplies the trust marker for each declaration. Each signature still describes its own conditions and effects.

```hue
trusted ffi from "user32.dll" {
    abi: System;

    @fn double_click_ms() -> u32
        symbol: "GetDoubleClickTime"
        ens: [result <= 5000]
        effects: [Dealloc];
}
```

On Windows, a `.dll` selector tries the configured native library directories and then the Windows system directory. Hue passes the located DLL directly to the linker. If no file is found, the linker can use a matching import archive. Native loading still requires the DLL to be present at run time. A group without `from` uses the project's usual link configuration, including libraries named by `#[link(...)]` directives. A bare library selector uses the target linker search. [Native search options](NATIVE_BUILD.md)

`abi` describes the calling convention. `from` describes the library. `symbol` sets the linker spelling. `hue verify --json` reports all three under `ffi` and shows separately which calls rely on reviewed foreign contracts.

`syscall` is reserved for a future raw kernel boundary. Such an interface needs a target-specific register ABI, service numbering, memory effects, and an explicit error model. Calling an OS library uses the ordinary FFI rules.

[Win32 example](../examples/ffi_windows/main.hue) · [Microsoft GetDoubleClickTime reference](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getdoubleclicktime) · [C callback and Hue export example](../examples/ffi_round_trip/)

## Imported C

```hue
use C "vendor/image.c";
use C "vendor/image.h";

#[abi(C)]
struct Image {
    width: i32,
    height: i32,
}

contract ValidImage(img: ^Image) {
    Readable(img, 1) && (*img).width > 0
}

trusted ffi fn image_width(img: ^Image) -> i32
    req: [ValidImage(img)]
    effects: [Read(img)];

fn main() -> i32 {
    let image = Image { width: 17, height: 4 };
    let width = image_width(^image);
    if width == 17 { 0 } else { 1 }
}
```

`use C` resolves relative paths from the declaring module's file and searches configured include directories for missing relative headers. A `.c` import compiles as a separate translation unit. A `.h` import exposes compatible declarations to Hue and includes the header in that module's generated C unit. The C implementation files include their own headers. Each explicitly imported header is parsed once per check, and each canonical `.c` file is compiled once per build. Repeated imports of one header share its generated declarations across modules.

The precondition checks that `img` points to a readable `Image` with a positive width. The effect metadata promises that C only reads the image. [Example project with matching header and implementation](../examples/inline_c)

### Automatic header bindings

Clang reads each explicit header with the selected x64 ABI, include paths, macro definitions and build profile. Compatible bindings enter the declaring module through ordinary Hue name lookup. The supported subset includes named structs with ordinary fields and fixed arrays, forward-declared struct tags for opaque pointers, scalar and pointer types, desugared typedef aliases, enum members, fixed-underlying enum aliases, and simple integral constants. Header-only functions with internal linkage can be called from `trusted C` in that module. C declarations pulled in by `#include` help Clang desugar types. To expose a record or symbol from an included header, import its defining header explicitly.

A generated function is an allocation-capable `ffi @fn` declaration with no trusted contract. A reached Hue call to it fails verification. Use the [project effects table](EXTERNAL_TARGETS.md#c-headers-into-hue) to review a generated signature without copying it. For full contracts, write a matching `trusted ffi fn` or `@fn` in the importing module. Hue compares the explicit prototype and any matching Hue record against the extracted types. Native builds also check the C header against the emitted declarations, including struct size, alignment, member types, and offsets. A nominal C type whose exact C spelling cannot be expressed by the emitted Hue declaration can still require a C wrapper even if widths match. [Opacity example](../examples/c_imports/main.hue)

Unsupported declarations are exposed as warnings and skipped. Variadic declarations, non-default calling conventions, incomplete types passed by value, recursively linked records, packed layouts, and ordinary enum types with an inferred underlying representation require a smaller ABI wrapper. Scalar callback parameters and their typedefs are supported as described below. Integer members of ordinary enums are available as constants. Hosted imports also translate header-local object macros made of supported integer literals and operators via Clang. Other macros stay in the C preprocessor namespace. Named unions can be passed through opaque pointers. By-value unions and direct member access require a wrapper. Clang AST output is bounded to 32 MiB per header. For large SDKs, keep the SDK include in a C source file or trusted C block and expose a lightweight header with the declarations Hue needs.

Use `hue verify PROJECT --json` or `hue build PROJECT --json` to inspect `c_bindings` and their original C locations and `c_header_diagnostics` with unsupported declarations. `--timings --json` reports `c_header_ms` separately from Hue resolution. Packaged Windows Hue uses its bundled Clang. Development and Unix installations use Clang on `PATH` or `--c-clang PATH`.

## Inline C

```hue
fn mix(x: u32) -> u32 {
    trusted C(x) -> u32 effects: [] {
        return x ^ (x >> 16);
    }
}

fn luminance(x: u8) -> u32 ens: [result <= 255] {
    return trusted C(x) -> u32
        ens: [result <= 255]
        effects: []
    {
        return (uint32_t)x;
    };
}
```

Each capture names a distinct local or parameter. Hue supplies the values in capture-list order. A value capture is copied, and a pointer or reference capture passes the address of its existing object. Use `-> Type` for an expression result and omit it for a block with no result. A C `return` returns from the block's generated C function. C expressions inside the braces use C syntax, including the shift in `mix`. Clauses outside the braces use ordinary Hue proof syntax.

File-scope `trusted C { ... }` contributes C declarations, definitions and preprocessor directives to its Hue module's C unit. Inline blocks in the same module can call its `static` helpers. Use `static` for names that should stay local to the C unit. A definition with external linkage follows normal C linker rules.

C block boundaries are recognized before C preprocessing. Keep braces balanced in the source outside comments, literals and preprocessing directives themselves. Native compilation checks function-body C in the emitted runtime closure. Frontend-only commands check the Hue interface.

For a writable pointer or reference, declare the foreign write separately from the caller's access authority.

```hue
#[abi(C)]
struct Color { r: u8, g: u8, b: u8, a: u8 }

fn clear_color(color: &mut Color) {
    trusted C(color) effects: [Write(color)] {
        color->r = 0;
        color->g = 0;
        color->b = 0;
    }
}
```

## Trust and proof

- Callable `trusted ffi` imports and inline `trusted C` blocks require explicit `effects` metadata. Use `effects: []` for audited code with no listed effects. Hue infers the footprints of checked wrapper bodies and exports.
- Hue checks `req` and the declared effects against the actual arguments. A pointer argument needs tracked live initialized storage and an explicit `Read` or `Write` entry. A write also needs a writable pointer. Declare each place C may write, even when it restores its original contents before returning. Hue invalidates affected facts across declared writes and carries the footprint through checked callers.
- An allocating inline block declares `Alloc` and needs an enclosing `@fn`. An allocating external declaration uses `trusted ffi @fn` and `@()` at the call site; its effect frame derives allocation permission directly from the marker. The legacy explicit `Alloc` remains accepted on `@fn`.
- The verifier relies on the C implementation honoring its declared effects and guarantees. An `ens` clause can supply supported scalar result facts, as in `luminance`. Hue reports those proofs as conditional on foreign trust.
- C must return normally, respect the declared effects, and leave Hue ownership intact. A pointer to Hue storage is valid for the call only. C must not retain it. C execution in compile-time evaluation or proofs is outside the subset.
- `hue verify PROJECT --json` exposes `assumes_foreign_contracts`, `foreign_effects` on declarations, direct `trusted_c` locations, and functions' reached calls. `hue check` reports a project with foreign trust as `CONDITIONAL`. Use the native trust policy to restrict such code in a build. [Trust policy](NATIVE_BUILD.md#trusted-c-policy)

### Slice buffers and C strings

Trusted interfaces can accept initialized `&[T]` and `&mut [T]` views of C scalars or C-layout Copy records. Each view supplies a typed pointer followed by a `uint64_t` element count. A byte slice therefore supplies its byte length. Inline blocks use `buffer_data` and `buffer_len` for a capture named `buffer`. Use `Read(buffer)` or `Write(buffer)` to declare the relevant effects over the supplied view. The caller proves liveness and bounds. The checker drops affected contents facts after a write while preserving the view extent. Keep C accesses within that extent and release all borrows by return. For C prototypes authored against the flattened interface, supply the Hue declaration explicitly. Raw Clang extraction exposes the two ABI arguments individually.

`&CStr` passes as `const char *` with a readable terminator. `CStr::literal` rejects an interior NUL. Hue can verify two supported Copy slices at an ordinary Hue function boundary when the caller proves their full extents disjoint, including when both are writable. Require `Disjoint(left, left.len(), right, right.len())` or the reversed form. Ordinary Hue-to-Hue calls also support one closed initialized Copy object and one complete Copy slice when either or both are writable. Require `Disjoint(object, 1, slice, slice.len())` (or reversed), which the caller must prove for their entire extents. Direct scalar or ordinary non-enum, non-prefix records with closed numeric/Boolean/character fields are supported; no raw addresses, owner-bearing or opaque references, or escaping pointer result are introduced by this form. This is not a foreign ABI extension. See `examples/disjoint_object_slice`. Trusted partitioned interfaces use the separate `Spawn(job, items)` protocol. [Scoped partition rules](SCOPED_THREADS.md#partition-proof)

Foreign implementations enter verified Hue through declared callback arguments or explicit `ffi export fn` symbols. The checker restricts these entry paths so independent native calls preserve storage and reentry guarantees. Foreign code must release borrowed storage by return under the applicable interface contract. [Data-stack reentry](DATA_STACKS.md)

## Callbacks and C-owned handles

[Example project](../examples/c_callbacks_handles/main.hue) · [C header](../examples/c_callbacks_handles/api.h)

Clang reads callback types such as `typedef int32_t (*ChooseValue)(int32_t)` from the header. Hue uses the imported `ChooseValue` type directly. The type carries no promise about when C invokes the callback.

```hue
trusted ffi fn apply_choice(choose: ChooseValue, input: i32) -> i32
    effects: [Call(choose)];

fn choose(input: i32) -> i32 {
    if input >= 0 { input } else { 0 }
}
```

`Call(choose)` means C may invoke the address zero or more times, synchronously on the calling thread, and must release it before returning. The same entry works for a callback captured by inline C. Hue checks each passed target independently. It must resolve to a verified, allocation-free Hue function with known empty external memory effects and no caller preconditions or foreign assumptions. Scoped `Spawn(job)` and owned `Start(job)` accept scalar integers and floats, and a scalar or unit result. `Spawn(job, items)` additionally passes a mutable element or a flattened mutable chunk view and restricts effects to that view. C and Cranelift use ordinary native function pointers with no runtime proof checks. [Hosted workers and callback effects](SCOPED_THREADS.md)

Use a handle protocol for C APIs that return nullable pointers to resources with a private layout. A concrete example is the [Win32 file/event adapter](../examples/win32_handle_kinds/main.hue). Windows represents both a file and an event as a `HANDLE`, and both are ultimately released by `CloseHandle`, but they are not interchangeable. The adapter exposes distinct C opaque tags (`typedef struct WinFile WinFile;`, `typedef struct WinEvent WinEvent;`) without dereferencing or allocating a wrapper object. The reviewed C implementation casts the original native handle back to `HANDLE` when calling the OS. Import the defining header with `use C`. A writable opaque pointer can be used as read-only, not vice versa. Existing APIs exposing `void *` can still use `^mut ()` with distinct close protocols.

```hue
use C "sdk.h";
use C "sdk.c";

trusted ffi @fn sdk_file_open(missing: i32) -> ^mut WinFile
    effects: [Acquire(sdk_file_close)];
trusted ffi @fn sdk_file_read_byte(file: ^mut WinFile) -> i32
    effects: [BorrowHandle(file, sdk_file_close)];
trusted ffi fn sdk_file_close(file: ^mut WinFile)
    effects: [Release(file)];

@fn read_first_byte() -> Option<i32> {
    let file = sdk_file_open@(0);
    if file.is_null() { return None; }
    let byte = sdk_file_read_byte@(file);
    sdk_file_close(file);
    byte
}
```

For this fixture, 0 opens the provided file and 1 attempts a missing file. The C adapter normalizes `CreateFileW`'s `INVALID_HANDLE_VALUE` to null before crossing the Hue boundary. `CreateEventW` already returns null on failure. The file and event have separate closing entry points that both delegate to Windows `CloseHandle`. An unexpected close failure terminates the fixture instead of returning as if release succeeded. An adapter for a potentially fallible close must not silently use an infallible `Release` contract. This is a deliberately narrow, audited Windows example, not a promise that every native HANDLE has the same rights, provenance, or close semantics.

- `Acquire(close)` promises null on failure or a fresh resource solely controlled by this protocol. It cannot silently free or alias another live resource.
- `BorrowHandle(handle, close)` checks that the handle is non-null, live and belongs to that exact closing function. C may use the opaque resource during the call, without releasing it or retaining the borrow.
- List one `BorrowHandle` per opaque input. Several inputs may refer to the same resource. A factory can borrow existing handles and also declare `Acquire`, for example to return a fresh clone while leaving the original live.
- `Release(handle)` is a nonallocating, infallible close with an implicit `Dealloc` effect. Every copy becomes invalid immediately, including for copying and null tests.
- `Dealloc` in a trusted acquire or borrow allows C to release its private scratch storage. Releasing a caller-supplied live handle still requires its matching `Release` operation.
- A direct null guard refines all local copies. Each acquired non-null handle must be closed on every normal return path. For this subset keep handles in direct local bindings, not aggregates or ordinary Hue return interfaces. Ordinary Hue functions may declare one checked borrowed handle as described below. No implicit destructor, dereference, or conversion to a reference.

A synchronous Hue function can use the same checked protocol without declaring a new trusted C boundary:

```hue
trusted ffi @fn sdk_event_signal(event: ^mut WinEvent) -> i32
    effects: [BorrowHandle(event, sdk_event_close)];
trusted ffi @fn sdk_event_is_signaled(event: ^WinEvent) -> i32
    effects: [BorrowHandle(event, sdk_event_close)];
trusted ffi fn sdk_event_close(event: ^mut WinEvent)
    effects: [Release(event)];

@fn signal_event(event: ^mut WinEvent) -> i32
    effects: [BorrowHandle(event, sdk_event_close)]
{
    sdk_event_signal@(event)
}
```

The caller must provide a non-null live handle with the exact closing function. The body receives a tracked, caller-owned handle identity; aliases share it and cannot release, escape or turn it into a reference. Nested ordinary wrappers must themselves be verified. For example:

```hue
@fn both_signaled(a: ^WinEvent, b: ^WinEvent) -> bool
    effects: [BorrowHandle(a, sdk_event_close), BorrowHandle(b, sdk_event_close)]
{
    if sdk_event_is_signaled@(a) == 1 && sdk_event_is_signaled@(b) == 1 {
        return true;
    }
    false
}
@fn tagged<T: Copy>(event: ^WinEvent, tag: T) -> T
    effects: [BorrowHandle(event, sdk_event_close)]
{
    let _status = sdk_event_is_signaled@(event);
    tag
}
```

The branch checks the second event only if the first is signaled. Hue checks the handle obligations on every evaluated edge independently; skipped calls contribute no effects or facts. `both_signaled(e,e)` is valid if the caller has a live matching handle; it cannot assume different addresses merely because there are two parameters. A live file cannot be passed to the event wrapper, even though Windows closes both using the same OS function. The acquiring function still owes the release on all non-null paths. Existing native calls remain audited as conditional on their reviewed implementation, and the wrapper does not create another native trust site. Use Read/Write/Dealloc in the checked effect list when relevant and use `@fn` for allocation permission; Dealloc never authorizes releasing the borrowed handle.

A useful standard-library example is `std::fs::read_into@(file, out)` / `write_from@(file, data)`, returning a `Transfer` with the proved byte upper bound. These do not close the open file. The protocol has no runtime token or extra guard; only the original factory's nullable result needs handling. An ordinary wrapper supports one to eight immutable borrowed handle bindings, each naming its exact closer. The caller may pass multiple aliases of the same live handle or separate handles. The abstract protocol tokens do not establish address inequality or a Disjoint proof. Ordinary Copy-generic wrapper arguments and results work as long as the opaque handle types and closer functions are concrete. A concrete ordinary wrapper may also name a selected provider Release slot instead of a raw declaration: `BorrowHandle(file, FileSystem::close)` resolves the same native ownership ID on the active target. An unavailable selected closer provides no frame or proof, makes the wrapper unavailable even if its body never calls the closer, and is rejected only when reached. The missing-closer form is initially limited to concrete authored ordinary functions. Trait-bound and compile-time value-generic wrappers, ownership transfer, and native entry boundaries remain separate features; a checked borrow wrapper cannot be exported to C or passed as an arbitrary native callback. The audit's function rows report `checked_effects` including resolved closer names. Cross-package standard-body caching conservatively excludes unresolved protocol-ID relocation.

An opaque type is identified by its canonical defining header and C struct tag. Use the same defining header throughout a project; independent headers with the same tag spelling are not interchangeable. Typedefs in the defining header preserve the tag identity. Standalone `hue bindgen --json` includes opaque types and their supported prototypes as metadata. Load those bindings with `use C`, not by copying standalone generated Hue source.

`HUE-F011` / `HUE-F012` report missing callback effects or target evidence. `HUE-F013`–`HUE-F015` cover invalid handle protocols, bad uses, and missing close or escape. `HUE-F016` covers opaque type misuse, including direct dereference, by-value use, and same-spelling types from different headers. Hue proves obligations at the call site. Non-retention and destructor identity are explicit trust assumptions. Retained pointers to Hue storage and owned handle transfer across ordinary Hue functions remain unsupported.

[Named handle example with a two-handle call and a clone](../examples/c_opaque_handles/main.hue)

## Declaration-only interfaces

An import without `trusted` can be checked and inspected as a declaration. A reached call requires a reviewed trust boundary. The full form uses `trusted ffi`. The narrower `#[trust]` form below describes scalar, buffer-read, and C-string contracts in frontend checks. A native call uses the ordinary `trusted ffi` form.

```hue
#[c_abi(sysv64)]
#[link(static("signal_helpers"))]
use std::ffi::CInt;
use std::ffi::CSize;

#[trust(read_noalloc(data, count))]
ffi fn sum(data: ^CInt, count: CSize) -> CInt;

fn try_sum(data: &[CInt], count: CSize) -> Option<CInt> {
    if count <= data.len() {
        return sum(data, count);
    }
    None
}
```

Put declarations at module scope. Use `pkg ffi fn` for package visibility or `pub ffi fn` for dependent packages. Inside `ffi { ... }`, write `fn` or `@fn` signatures and mark each `pkg` or `pub` as needed. Import C types such as `CInt` from `std::ffi`.

## Targets and layouts

Without a named board, the default is `win64` on x64 Windows, `apple_arm64` on Apple Silicon macOS, and `sysv64` on x64 Linux. The root can select the ABI with `#[c_abi(...)]` for frontend checks. The normal native backends require the matching host profile. An explicit external C target with `arch = "aarch64"`, `abi = "aapcs64"`, `data_layout = "lp64-le"` supports little-endian AArch64 ELF; `#[c_abi(aapcs64)]` requires that target. AAPCS64 uses the LP64 scalar sizes in the `sysv64` column below, but not the x86-64 register convention. Apple Silicon macOS uses the distinct `apple_arm64` LP64 profile with Mach-O objects and executables. Windows ARM64 is not claimed by either profile. [External C targets](EXTERNAL_TARGETS.md) explicitly select a target ABI and toolchain, including for cross-builds. The `x86_64-qemu` firmware target selects `sysv64` on every host and rejects an incompatible source ABI. Firmware does not link reached foreign C sources. These profiles use Microsoft x64 LLP64 and System V x86-64 LP64 calling conventions, with little-endian layout and signed plain C `char`. The C toolchain handles aggregate passing, registers, stack frames and linkage. Build all external code with matching ABI settings. [System V AMD64 ABI](https://gitlab.com/x86-psABIs/x86-64-ABI/-/blob/master/x86-64-ABI/low-level-sys-info.tex) · [Microsoft x64 conventions](https://learn.microsoft.com/en-us/cpp/build/x64-software-conventions) · [Microsoft x64 calling convention](https://learn.microsoft.com/en-us/cpp/build/x64-calling-convention)

| `std::ffi` name | `sysv64` | `win64` |
| --- | --- | --- |
| `CInt` | signed 32-bit | signed 32-bit |
| `CUInt` | unsigned 32-bit | unsigned 32-bit |
| `CLong` | signed 64-bit | signed 32-bit |
| `CChar` | signed 8-bit | signed 8-bit |
| `CFloat` | 32-bit floating representation | 32-bit floating representation |
| `CDouble` | 64-bit floating representation | 64-bit floating representation |
| `CSize` | unsigned 64-bit | unsigned 64-bit |

Integer names resolve to the corresponding Hue integer types. Floating types can occupy fields or pass through supported interfaces. Hue floating-point arithmetic remains future work. Fixed-width integers and raw C pointers also have C layout. The supported scalar types use alignment equal to their size. Raw pointers have size and alignment 8.

`#[abi(C)]` on a named struct uses declaration order, alignment padding per field and trailing padding to the maximum field alignment. Nonempty fixed arrays preserve element alignment and stride. Nested records need C layout. Layout arithmetic is checked. Inspect sizes, alignments and field byte offsets with `hue symbols --json`. Hue references, heap owners, options, Hue booleans and Unicode `char` do not have C field representations here. Packed layout, by-value unions, bit fields, recursive declarations and zero-sized array extensions are outside the subset.

Native imports accept integers, C floating types, supported C-layout Copy records, typed pointers, and the buffer and callback forms described above. Supported results include void, scalars, C-layout Copy records, and opaque pointers under a matching handle protocol. A fixed array in a C-layout record becomes a C array field. A standalone fixed array captured by inline C uses an aggregate with an `items` field. For records used at the boundary, generated C checks the expected field types, byte size, alignment and field offsets. Use a complete matching C tag in the imported header for a shared record definition.

`#[link(static("name"))]` and `#[link(dynamic("name"))]` select native libraries from the project root. Each name has one selection. The toolchain searches its normal library paths plus any supplied `--c-library-path` directories. Link and load availability depend on the host toolchain and runtime. For an explicitly located archive, use `#[link(static("D:/SDK/engine library.a"))]` (or an absolute Unix path). Hue resolves that exact regular `.a` or `.lib` archive and passes it as one linker input; there is no library-name search fallback. Thin archives, linker scripts, dynamic paths and missing files are rejected. The target toolchain still validates compatibility. [Host build options](NATIVE_BUILD.md#building-with-c)

## Raw pointers and C strings

`^T` and `^mut T` are nullable raw pointer representations. In type positions, `*const T` and `*mut T` name the same types. `^()` and `^mut ()` are opaque C `void` pointers. An ordinary address received from C has opaque provenance even after a null test. The explicit scoped `Loan` protocol below is a separately reviewed exception. A raw address created over known Hue storage can be dereferenced or used to create a reference when its provenance, extent, alignment and lifetime are established. A supported trusted read contract checks a Hue view at the boundary. It does not promote returned opaque addresses to references.

`CStr::literal("Hue")` gives a verified `&CStr` over static NUL-terminated bytes. Equal literals may share the same address. The constructor rejects interior NULs. `.len()` counts bytes excluding the terminator. `@CStr::literal("Hue")` copies the bytes and terminator into Hue-owned `@CStr` under the existing heap policy. Borrow it with `&owned`. Its cleanup uses Hue's allocator and invalidates borrows. C may only borrow it through an applicable trusted contract. Adopting C-allocated strings, passing ownership to C and proving a raw string's termination are future boundaries.


### Allocation-free scoped foreign loans

A native engine may lend existing storage rather than allocate or copy a state record:

```hue
#[abi(C)]
struct State { hits: i32 }
trusted ffi fn open_state(enabled: i32) -> ^mut State effects: [Loan(close_state)];
trusted ffi fn close_state(state: ^mut State) effects: [EndLoan(state)];
```

`Loan(close)` promises either null or one properly aligned, fully initialized, writable object that is exclusively accessible to the caller, disjoint from every other live Hue view, and remains stable until the exact typed `EndLoan`. No reentry, retention, unwinding, concurrent changes or ownership transfer are permitted. The opener and closer are allocation-free; the closer ends the loan without freeing the underlying object. The compiler verifies a nonnull guard, tracked provenance, matching close, closed lifetime and invalidation of derived references. It rejects nested native loans, foreign calls and dynamic dispatch while a loan is live. An ordinary Hue helper may run within the scope when independently verified, allocation-free, statically resolved, with a known memory footprint and only closed scalar/record values or references to closed objects. The normal callee obligations still apply, and neither the native loan token nor an escaping borrowed return is allowed. Ordinary inline arrow closures can still capture lexical locals and operate on the borrowed object in-place. The macro can create a hygienic local token and close after the inline expression; no callback ABI or capture allocation is required. This is conditional on the native promise, not a proof of the external implementation. Closed scalar records only; pointer-containing, invariant-bearing, prefix-initialized and enum payload records are not accepted. See [native scoped loan example](../examples/scoped_native_loan/main.hue).

## Specialized frontend trust directives

The declaration-only interface can be inspected without a trust directive. A reached call needs an explicit `#[trust(...)]` contract. Hue checks the caller's obligations and records the reviewed promise. All supported contracts assume normal return without unwinding across Hue, no callbacks and no unsanctioned access to Hue-managed memory.

| Directive argument | Hue checks before the call | C promises |
| --- | --- | --- |
| `scalar` | Scalar arguments and a supported result type | Behavior respects the isolated foreign boundary and returns a valid value of the declared type. Raw results remain opaque. |
| `read(data, count)` | Live initialized `&[T]`, matching C scalar element layout, and `count <= data.len()` in elements | Reads at most that many elements and does not write, free or retain the buffer. |
| `cstr(data)` | Live verified `&CStr` | Reads through at most the terminator and does not write, free or retain the view. |

Use `scalar_noalloc`, `read_noalloc` or `cstr_noalloc` when the reviewed external implementation also guarantees no allocation. Otherwise a declaration uses `@fn`, callers acknowledge it with `@()`, and it cannot be reached in allocation-free Hue code. An externally managed allocation does not use Hue's selected allocator or establish a Hue ownership fact. A read contract borrows for the call only. Pointer retention, mutable buffer contracts, ownership transfer, callbacks and arbitrary foreign postconditions remain unsupported.

Verification records direct assumption sites and exposes the dependency transitively. Trusted foreign calls make the project result `CONDITIONAL`. The C declaration itself is `DECLARED` with no verified body. Reached foreign calls require a trust contract and discharge the caller checks. Compile-time evaluation cannot call C. The ABI profile, link declarations and typed foreign contracts participate in cache invalidation.

## Binding generation

`hue bindgen header.h --abi win64` parses C and emits Hue source. Windows defaults to `win64` and uses the package's native tools and Windows headers. Linux x64 defaults to `sysv64` and Apple Silicon macOS defaults to `apple_arm64`; both use `clang`, configurable via `--clang`. `--abi aapcs64` selects the AArch64 LP64 declaration profile; for SDK headers prefer the explicit external target and matching sysroot. `--ast ast.json` reads a saved Clang AST produced for the same ABI and header. JSON mode returns the generated source and unsupported-declaration diagnostics separately. The generator handles named ordinary structs and monomorphic prototypes with supported types. It carries C file, line and column in generated comments. It emits `pub ffi @fn` declarations and leaves trust directives for the library author or reviewer to supply.

Unsupported declarations produce `HUE-B001` and a nonzero exit. The command can still emit the declarations it supports. Check those interfaces with `hue check` and review the linked implementation before supplying a trusted contract. [Clang AST documentation](https://clang.llvm.org/docs/IntroductionToTheClangAST.html)

Private ordinary owning-record loans additionally permit checked inline
`@String.try_append@` without consuming or moving the record. The native
lender must supply an exclusive live transitive graph using the compatible
hosted allocator. On successful growth the replacement backing stays tied
to the exact lender field and old views are invalidated; a new view dies
at close. Refusal leaves the old value intact. A custom slot-provider loan
is conservatively rejected. The owner record itself cannot be moved,
destroyed, or replaced while loaned. Direct bounds-proven Copy element writes into an exact
owned array field also preserve the lender descriptor and backing identity.
Same-field UTF-8 views lose their proof after a write; disjoint sibling field
views remain valid. This does not admit owner replacement, growth, indirect
mutable escaping views, or nested loans. Allocating scalar FFI exports remain
a separate obligation (ordinary `ffi export @fn` is rejected).

### Private native byte-span entry

An explicitly trusted executable export can receive one read-only `&[u8]`
as `const uint8_t *data, uint64_t length` alongside scalar inputs. The native
caller must establish a valid initialized contiguous extent, immutable and
live throughout the call. A scalar result or a closed unique Hue record
owner can be returned; the latter owns its own data, never borrows that
extent. Such exports may perform verified hosted allocation. They cannot
read mutable globals, write through the borrowed span, take other raw
pointers, or publish a public library header. The trusted caller assumption
is reported in the verification audit. See `examples/native_byte_span`.
