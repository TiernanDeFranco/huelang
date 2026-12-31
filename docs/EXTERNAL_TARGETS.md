# C bindings and external toolchains

Start with [the mock SDK project](../examples/vendor_sdk/). One Hue build verifies the
application, imports declarations through Clang, emits C and a public bridge header,
compiles the adapters, checks objects and links an executable. No separate build project
is needed. This workflow covers two hosted x86-64 ABIs. No proprietary SDK was used.

## Run the example

From the repository root, with `hue`, `clang`, `gcc` and `g++` on PATH, use the
matching host target. On Windows use a matching MinGW-w64 toolchain. On Linux
replace `windows-` with `linux-` and choose an appropriate output filename.

```sh
cd examples/vendor_sdk
hue verify . --target windows-hue.toml --audit --json
hue build . --target windows-hue.toml --out demo.exe --json
./demo.exe
hue run . --target windows-vendor.toml
```

The first program prints a handle value of 33 and platform 1. The second prints
`vendor startup` and platform 2. Both must print
`callback=12 roundtrip=33 caught=-901 packet=34` and exit zero. The mock implements
a synchronous callback, an opaque heap resource, a C++ class and a deliberately
throwing call. The packet passed by value has size 12, alignment 4 and offsets 0 and 4.

## Installed target packs

Projects can select a target installed beside the compiler without a project-specific
toolchain manifest:

```sh
hue build . --target linux-x64
```

A project `[targets]` entry still takes priority. Otherwise Hue looks for
`libexec/targets/<name>.toml` relative to the running compiler executable.
The target's name must match the selected alias. No other target is loaded or
executed and an unavailable target is an explicit diagnostic.

Target manifest path values are relative to the manifest; use the reserved
`${HUE_TARGET_DIR}` expansion inside argv values that combine flags and paths
(for example `--sysroot=${HUE_TARGET_DIR}/../sysroots/linux-x64-musl`).
This value is always computed from the manifest location, not the environment.
That lets the compiler, target drivers, headers, libraries and startup objects
move together without requiring machine-specific environment variables.
An installed target pack must actually supply its compatible SDK/sysroot and
driver; naming a target alone does not install it or authorize a download.

The x86-64 Linux musl target has been cross-built and executed on Windows using
a relocated Hue distribution, a compatible Clang/LLD toolchain and musl sysroot.
Console targets still require the authorized vendor toolchain and SDK.

## C headers into Hue

Use the existing source import. For example, a minimal SDK declares
`int32_t sdk_value(int32_t value);` in `sdk.h` after including `<stdint.h>`.
Implement that symbol in `sdk.c`. The complete Hue side can be this small.

```hue
use C "sdk.h";
use C "sdk.c";

ffi export fn game_main() -> i32 { sdk_value(40) }
fn main() -> i32 { game_main() }
```

```toml
name = "demo"
entry = "main.hue"

[build]
c_includes = ["include"]
c_defines = ["SDK_VERSION=2"]

[build.c_contracts]
sdk_value = "effects: []"
```

`use C` looks beside the importing module first. For a relative `.h`, it also
searches configured include directories. Use an explicit import for each header
whose declarations should be visible. Included dependencies still influence type
resolution, active branches and macro values. Each physical header is parsed
once per check and each imported `.c` is a separate translation unit.

Inspect `c_bindings` and `c_header_diagnostics` in `verify --json` or
`build --json`. The entries include Hue declarations and source locations.
An unreviewed prototype generates `pub ffi @fn sdk_value(arg0: i32) -> i32;`.
The reviewed example generates
`pub trusted ffi fn sdk_value(arg0: i32) -> i32 effects: [];`.
A header alone gives no permission to call foreign code. Use a matching manual
`trusted ffi` declaration for richer preconditions and postconditions, or the
project's `[build.c_contracts]` table for effects without a duplicate prototype.
Keys name C functions in the entry package. Unknown, ambiguous and explicitly
redeclared matches fail. Parameters are numbered from `arg0`. Prefix the clause
with `@ ` for an allocation-capable interface.

```toml
[build.c_contracts]
vendor_run = "effects: [Call(arg0)]"
vendor_handle_new = "@ effects: [Acquire(vendor_handle_release)]"
vendor_handle_value = "effects: [BorrowHandle(arg0, vendor_handle_release)]"
vendor_handle_release = "effects: [Release(arg0)]"
```

`Call` permits synchronous use of the supplied verified Hue function pointer.
The native side must release the callback before returning. The factory returns
null or a fresh resource. Check for null, borrow only while live, and release
each successful acquisition once. A release invalidates all aliases. See
[FFI](FFI.md#callbacks-and-c-owned-handles) for exact effects and restrictions.

### Translation limits

* Clang parses C11 with the selected triple, sysroot, include paths, defines,
  signed plain char and profile. Fixed-width integers, supported C scalars,
  typed pointers, ordinary named structs, fixed array fields, supported typedefs,
  enum constants and fixed-underlying enum aliases follow [the ABI rules](FFI.md#targets-and-layouts).
* Struct forward declarations and named unions are nominal opaque types behind
  pointers. Union contents, active-member rules and by-value unions stay inside C.
  Use a wrapper for packed or bit-field records, recursive layouts, inferred enum
  representations in signatures, variadics and nondefault calling conventions.
  Unsupported declarations produce header diagnostics. A required missing
  binding fails resolution. Use a small declaration header for large SDKs.
* Hosted source imports use Clang preprocessing and constant evaluation for
  header-local object-like integer expressions such as `(1u << 2)`.
  Function macros, text, floats, expressions needing identifiers and arbitrary
  preprocessing code stay in C. Invalid integer probes can require a smaller
  header. Standalone `hue bindgen`, saved ASTs and firmware retain the AST-only
  path. Parser output is bounded to 32 MiB per invocation.
* Bindings are regenerated at each check, including checks using the persistent
  proof cache. The proof cache keys semantic inputs separately. External builds
  compile all selected units each time. The host foreign object cache cannot
  be combined with `--emit-header`.

## Hue exports into C and C++

Mark a checked native definition `ffi export fn`. The default symbol is its
function name. Use `symbol: "game_main"` for a different linker name.
`abi: C` and `abi: System` both select the platform convention on these profiles.
Use `#[abi(C)]` on named Copy records. Ordinary exports must accept all ABI-valid
inputs and satisfy the verifier's allocation, state and reentry restrictions.
A checked executable export can depend on reviewed external calls. Such an
export stays conditional. Trusted raw caller contracts require a checked wrapper
for header generation. The library producer keeps its separate contract policy.

`--target` implies header generation. For a regular hosted project, including
the minimal example above, keep native compilation or select the C emitter.

```sh
hue build . --backend cranelift --emit-header --out app
hue build . --backend c --emit-header --out app-c
```

Include `"hue_bridge.h"` in your adapter. Hue adds the build directory to
quoted include lookup. The public file contains entry-package exports and
trusted FFI prototypes, public type definitions, linkage guards and compile-time
ABI checks for C11 and C++17. A record already defined by the SDK can be used
by including its definition first and defining `HUE_EXTERNAL_TAG_Name`
for the matching tag before the generated header. Field, layout and alignment
checks still apply. For adapter sources force-included by the target, supply
any such prerequisite include and define in the driver flags or use a distinct
wrapper record. Native callers can also consume [generated library headers](HUELIB.md).
The archive reader recognizes the exact generated C++ linkage guard and older
scalar headers without it.

Target adapter files receive the bridge as a forced include. Supply matching
`extern "C"` and `noexcept` declarations in C++ and catch exceptions before
returning. A C++ declaration without a matching exception specification can
conflict. Keep such SDK declarations behind the adapter. Classes, templates,
overloads and nontrivial objects stay private to C++. Do not allow exceptions,
panics or nonlocal jumps to cross a native frame. Use status values or explicit
out parameters. The C++ example keeps a native function pointer in a scoped
thread-local slot. Hue calls the typed C thunk while that pointer is live.
An arbitrary function pointer from native code does not become a verified Hue callback.

## Target format 1

Select an explicit TOML file with `--target FILE` or a named profile with
`--target NAME` for one executable in a `hue.toml` project. Paths in the target
resolve relative to that file. To declare named targets in the package manifest:

```toml
[targets]
windows-sdk = "targets/windows-sdk.toml"
controller-stub = "targets/controller-stub.toml"
```

The ASCII key must match the selected target manifest's `name` exactly, including case.
PascalCase named providers such as `MockTarget` can be selected with
`hue build --target MockTarget` just like lowercase profiles. Names that differ
only in case are rejected to keep artifact directories unique on every filesystem.
Paths are local relative `.toml` files; selecting a profile explicitly loads
only that manifest, and a missing unused SDK does not break another build.
Use an explicit `./path.toml` to bypass name selection. Unknown names fail
with the declared choices. Native outputs are isolated under the selected
target's name. The compiler does not load the SDK or execute a tool simply
because the profile is declared.

See [typed platform stubs](../examples/portable_platform/) for distinct
window types, keyboard/mouse versus controller raw device APIs, optional
portable game actions, and the same statically specialized game loop. These
are hosted x86-64 test adapters, not proprietary console SDK support.
Tool names without a directory use PATH. A driver can also be an argv array
whose first element names the program and remaining elements are fixed arguments.
Hue never splits command strings or launches a shell for these steps. **Review
the target before use.** Even frontend checks can execute its configured Clang.

```toml
format = 1
name = "demo-linux"
arch = "x86_64"
abi = "sysv64"
data_layout = "lp64-le"
os = "linux"
environment = "hosted"
backend = "c"
capabilities = ["heap", "io"]
entry = "vendor"
entry_symbol = "game_main"

[modules]
platform = "simulator.hue"

[toolchain]
cc = "gcc"
cxx = "g++"
linker = "g++"
header_clang = "clang"
header_target = "x86_64-unknown-linux-gnu"
sources = ["vendor_sdk.cpp", "vendor_startup.cpp"]
includes = []
library_paths = []
libraries = []
startup = []
flags = []
cflags = []
cxxflags = []
ldflags = []
```

* Supported profiles: `arch = "x86_64"`, `win64`, `llp64-le`, `windows`
  with COFF/PE64; `arch = "x86_64"`, `sysv64`, `lp64-le`, `linux` with ELF64;
  and `arch = "aarch64"`, `aapcs64`, `lp64-le`, `linux` with little-endian
  AArch64 ELF64; Apple Silicon: `arch = "aarch64"`, `apple_arm64`, `lp64-le`, `macos` with ARM64 Mach-O. `os = "none"` (non-Apple profiles) disables OS selection while retaining the
  declared hosted ABI, object format and runtime requirements. The compiler
  checks architecture consistency, generated C layout assertions, and object
  and image format; the external compiler implements register classification.
  Apple and Windows ARM64 are not this AAPCS64 ELF profile. External targets
  exclude APE, firmware, prebuilt host `.huelib` dependencies and Cranelift.
  `run` checks the host OS and architecture.
* [AArch64 cross-build fixture](../examples/aarch64_sdk/) demonstrates a generic
  ELF/AAPCS64 C SDK adapter, an imported LP64 scalar, a C record passed and
  returned by value, and a generated bridge. It is cross-linked with Clang
  and LLD, not executed on ARM64 in the Windows gate. This does not implement
  or validate a proprietary console runtime or SDK.
* `entry = "hue"` uses Hue's ordinary `main` and omits `entry_symbol`.
  `"vendor"` emits the export closure and requires a native startup file or
  adapter to call the named export. `"c-main"` generates a C `main(void)`
  that calls the specified `int32_t(void)` export. A compile-time type check
  rejects incompatible signatures. Avoid supplying a second main.
* `entry = "vendor-main"` maps ordinary Hue `main.hue` onto the C-linkage
  symbol required by an SDK startup object, without an authored `ffi export`
  wrapper or separate C/C++ launcher. For example:

  ```hue
  use C "sdk.h";
  fn main() -> i32 { sdk_value(40) }
  ```

  ```toml
  entry = "vendor-main"
  entry_symbol = "sdk_game_main"
  ```

  Hue generates `int32_t sdk_game_main(void)` and its C/C++ bridge declaration;
  an ordinary `fn main() { ... }` returns zero. Allocating `@fn main` works as
  with hosted main. The SDK supplies the real startup and must invoke this
  entry exactly once on its initialization thread. No implicit process argv
  exists in this mode; use the ordinary hosted entry or a typed explicit SDK
  adapter for other signatures/calling conventions. This is a target contract,
  not a claim about actual console SDK startup signatures.
* `[modules]` maps a logical root to a Hue file. Application code can use
  `use platform::platform_id;` in all builds. The selected file must export
  that function. The fixture's ordinary `Platform` trait requires a result
  from 1 through 2 and the concrete `Device` implementation checks that
  contract. Selection happens during resolution with no runtime switch.
* `features = ["keyboard_mouse", "gamepad"]` selects project-defined compile-time
  feature switches. They are independent from the standard capability allow-list;
  naming a feature `heap` or `io` grants no access to those APIs. Unlisted features
  are false. Names are lowercase ASCII identifiers up to 64 bytes, at most 256
  per profile. Use `#[feature(keyboard_mouse)]` before one declaration/import/method,
  `#[feature(!keyboard_mouse)]` for its absence, or
  `#[feature(keyboard_mouse)] { ... }` for a group. Nest in `#[target(Windows)] { ... }`
  or vice versa to intersect conditions. The compiler parses inactive syntax
  but excludes its declarations and paths before module discovery; a reference
  to an inactive API outside a selected branch is a normal resolution error.
  Plain targets have no custom features. Profile features appear in verification
  audits and participate in shared and session source-cache identities.
* Capabilities gate optional standard modules `io`, `fs`, `os`, `parallel`,
  `thread`, `compress`, `window`, `dylib`, `net`, `process` (also accepted as `std::io`, etc.).
  Existing OS restrictions still apply. Omitting `heap` selects the existing
  heap prohibition, including foreign effects that Hue cannot certify.
  Capabilities are compile-time checks on Hue code. They cannot sandbox a native SDK.
* Provide GNU-compatible C11 and link drivers. `cxx` is required for `.cpp`,
  `.cc` and `.cxx`. Choose a linker driver that supplies the required runtime.
  `header_clang` and `header_target` are required for header imports.
  `sysroot` goes to the parser, compilers and linker. `flags` goes to all
  drivers, `cflags` to the C compiler and header parser, `cxxflags` to C++,
  and `ldflags` to the link driver. Use matching preprocessing settings across
  the ABI. Keep driver-specific subcommands in the argv prefix.
* `sources` lists additional C/C++ adapters. List a source once. `startup`
  lists prebuilt relocatable objects before generated objects. `library_paths`
  and `libraries` add `-L` directories and ordered `-l` names. Existing Hue
  native link declarations still apply. Supply linker scripts, startup overrides
  and runtime choices in the selected driver's flags as needed.

For a local SDK, use environment references in path, tool and flag strings.
Keep resources outside the source tree, or in an ignored `.hue-sdk/` directory.
Keep machine-specific definitions in `*.local.toml`. For example, the following
entries can replace the empty lists in the toolchain above.

```toml
sysroot = "${SDK_ROOT}/sysroot"
includes = ["${SDK_ROOT}/include"]
library_paths = ["${SDK_ROOT}/lib"]
libraries = ["sdk_runtime"]
startup = ["${SDK_ROOT}/crt0.o"]

[[package]]
program = "${SDK_ROOT}/bin/pack"
args = ["{artifact}"]

[[deploy]]
program = "${SDK_ROOT}/bin/send-to-test-device"
args = ["{artifact}"]
```

These program names are placeholders. Only `build --package-target` requests
packaging. Only `build --deploy` requests deployment. Specify both to run both
groups in order after a successful link and publication. Each step runs in
the target directory, receives the absolute published `{artifact}` path and
stops the sequence on failure. Review local outputs, diagnostics and JSON
before sharing them. Generated C can reference local absolute header paths.

## Artifacts, evidence and review

Normal output is under `.output/<target-name>/<dev|release>/` unless configured
otherwise. With `--out demo.exe` the adjacent `demo.exe.hue/` contains the public
`hue_bridge.h`. The external pipeline also writes private `program.h`, the forced
`hue_abi.h` checks and `unitN.c` translation units. Only the public bridge is an
API. A build checks every compiled and startup object plus the linked image
for the selected format, architecture, width and byte order. The linker resolves
archive members. Binary headers cannot prove the calling convention or semantics
of precompiled code. Audit the SDK's own ABI, runtime and ownership documentation.

Use `verify --audit --json` for foreign contracts, signatures, ownership,
lifetimes, callbacks, no-unwind obligations and conditional sites. The external
site records target and native input digests and library names. It does not
attest the full SDK, resolved library bytes, environment or toolchain.
`--deny-trust` rejects conditional sites. Ordinary builds omit proof
instrumentation. Use `--instrument-trust` explicitly for supported test checks.

Reproduce the executable tests with the host tools above plus GNU ar and objcopy.
Set `HUE_TEST_PORTABLE_CLI` to a matching staged Windows CLI for host-native tests.

```sh
cargo test --locked --test vendor_sdk --test external_targets --test auto_header_native --test audit_boundaries -- --include-ignored
cargo test --locked --lib bridge_header -- --include-ignored
cargo test --locked --lib ffi::bindgen -- --include-ignored
```

Windows x64 testing used GCC/G++ for the external builds and the packaged native
tools with C and Cranelift for host builds. A separate Windows-to-Linux check used
the Linux manifests with these driver substitutions, retaining the Linux Clang
triple. The two ELF executables ran in x86-64 Ubuntu under WSL.

```toml
cc = ["zig", "cc", "-target", "x86_64-linux-gnu"]
cxx = ["zig", "c++", "-target", "x86_64-linux-gnu"]
linker = ["zig", "c++", "-target", "x86_64-linux-gnu"]
```

Use a target-matched Clang sysroot when the SDK needs additional system headers.
Inspect `objdump -f` and `nm -g --defined-only` on unstripped images. The fixture
checks plain C symbols and program results. Device startup, packaging, deployment,
console ABI compatibility and production SDK behavior require independent tests
with authorized tools and hardware.

### Compile-time target properties inside functions

The selected target can also be queried in ordinary expressions, proof
assertions and staged branches, including generic specialization:

    fn device_class<T: Copy>(value:T)->i32 {
        #if target_feature("keyboard_mouse") { 1 }
        #else { 2 }
    }

`target_os("windows" | "linux" | "macos" | "none")` describes the
selected source projection (freestanding reports none). `target_arch`
takes x86_64 or aarch64; `target_abi` takes win64, sysv64, aapcs64 or apple_arm64.
They describe the selected ABI, not the machine running the compiler.
`target_hosted()` reports the selected source environment.
`target_feature("name")` is true only for a feature declared by the
selected external target profile; an ordinary host has no custom features.
`target_shader_backend("vulkan" | "d3d12" | "metal")` reports the GPU compiler
selection, independently of the CPU backend. Ordinary hosted Apple arm64
CLI projects default to Metal, other hosts, non-native explicit source ABIs and APE/external/freestanding/
firmware profiles retain Vulkan by default. Explicit `--shader-backend` takes precedence.
Programmatic compiler sessions retain their Vulkan default unless opted into
native defaults. The standalone `hue shader` command is unchanged. It does not
probe the GPU or add a runtime dependency. A staged `#if` whose condition is
known from literal target facts (`target_shader_backend`, `target_feature`,
`target_os`, Boolean literals and Boolean operations) checks syntax on both
sides but discovers scoped imports only in the selected branch:

    #if target_shader_backend("d3d12") {
        use pkg::shaders::mesh::vertex_dxil;
        let code = vertex_dxil();
    } #else {
        use pkg::shaders::mesh::vertex_bindless;
        let code = vertex_bindless();
    }

Type-dependent staged conditions still use the normal specialization pass;
this early import selection is deliberately limited to known target facts.
Property names must be literal strings; invalid property spellings are
diagnosed. All results are compile-time Boolean constants, not API calls
or runtime detection. Custom features never grant OS capabilities or
bypass the compiler's target gate.

Tests switch Windows/Linux and feature profiles on identical source
with persistent caching, reject changed assertions, verify AArch64
profile queries on an x64 compiler, and check that host native C and
Cranelift specialization contain no runtime target branch.

### SDK linker argument dialect

The default target invokes a GNU-compatible link driver. A licensed SDK
may instead provide a linker with different switches. Set optional typed
`[toolchain].link_arguments` to describe its exact argv; no shell, generated
build system or per-game launcher is necessary. For example, a COFF SDK
with a Microsoft-style linker (illustrative SDK paths):

```toml
[toolchain]
cc = "${SDK_CC}"
linker = "${SDK_LINKER}"
startup = ["${SDK_STARTUP_OBJ}"]
library_paths = ["${SDK_LIB_PATH}"]
libraries = ["kernel32"]
ldflags = ["/SUBSYSTEM:CONSOLE", "/MACHINE:X64", "/ENTRY:sdk_start"]
link_arguments = ["{startup}", "{objects}", "/LIBPATH:{library_paths}", "{libraries}.lib", "/OUT:{output}"]
```

Each placeholder occurs at most once. `{output}` and `{objects}` are required;
`{startup}`, `{library_paths}`, and `{libraries}` are required for corresponding
nonempty build inputs. For authored `#link` directives, `{archives}` expands
explicit static archive paths; `{static_libraries}` and `{dynamic_libraries}`
expand their respective named libraries, using the SDK-specific prefix/suffix
chosen by the target author. Missing groups for actual link inputs fail the
build; no libraries or objects are silently omitted. The target author chooses
semantically correct linker arguments for static versus dynamic libraries.
Paths containing spaces remain a single argument. Object, startup and archive
placeholders must be standalone. Other placeholders can have a literal
prefix/suffix, e.g. `/OUT:{output}`. SDK-specific linker driver arguments and
`ldflags` are passed as-authored; Hue does not inject GNU linker flags,
C compiler flags or `--sysroot` in this mode. Compilation stays in the
existing GNU-compatible C/C++ driver dialect. The actual SDK ABI, proprietary
format and compiler/linker support must still match a Hue-supported target;
no proprietary console SDK was used here.

Verified Windows x86-64: actual Microsoft `link.exe` and actual Windows SDK
Kernel32 import library, a separately compiled mock vendor startup object,
ordinary Hue `main` mapped to the vendor entry, and a call back into the
startup object's SDK function. Development and release PE images execute
with exit status 29. The test also rejects an unmapped dynamic library before
linking and malformed/missing/duplicate placeholder manifests, and all 13
external-target tests pass. No proprietary console runtime tested.

### Lexical imports in a target entry point

Ordinary Hue `use` declarations may be written inside function bodies or nested
blocks. They import explicit names, modules, aliases or named groups from the
selected source graph. Their names exist from the declaration to the end of that
block, not at module scope. A nested block may import a different name with the
same spelling; an overlapping local value/type binding is rejected rather than
silently changing the meaning of a program. Glob and direct `use C` imports
remain module-level; wrap SDK headers in a Hue platform module.

The existing declaration selectors also eliminate imports in whole inactive
functions. In a function, `#[feature(name)] { ... }`, `#[feature(!name)] { ... }` and
`#[target(Windows)] { ... }` are lexical blocks selected before source discovery.
An inactive body is syntax-checked but contributes neither imports, native
modules, nor runtime operations. The block must be used as a statement when
inactive (its value is unit). For example, a generated engine entry could use:

```hue
#[feature(switch)]
@fn main() -> i32 {
    use pkg::platform::switch::run;
    run@()
}

#[feature(desktop)]
@fn main() -> i32 {
    use pkg::platform::desktop::run;
    run@()
}
```

No SDK implementation is required to verify the *other* feature profile. Actual
SDK bindings, native libraries, startup symbol and link arguments remain in the
selected platform module and target recipe. Ordinary runtime `if` branches are
not dependency gates: both branches must resolve. A typed `#if` evaluated later
in specialization is also not a replacement for source-discovery selectors.

### Generated loose-source entry and Windows native data regions

For a generated single Hue entry, use an explicit target TOML path, an explicit output, and ordinary source dependencies: `hue build generated.hue --target ./sdk.toml --extern api=path/to/lib.hue --out game.exe`. Named profiles, workspace locking, packaging and deployment remain project operations. The external target ABI, environment, resource capabilities and heap policy still apply to the generated entry and dependencies. The SDK manifest and compiler inputs remain protected from output replacement.

A verified hosted Windows x86_64 SDK target can explicitly declare `virtual_data_stack` among its capabilities. This allows the same guarded, lazily committed private VirtualAlloc backing as native Windows Hue. Without it, external targets retain conservative fixed-storage limits. Linux/console/other SDK declarations cannot enable this Windows-specific capability. It does not turn large logical data-stack capacity into a physical stack frame or implicit heap allocation.

### Offline D3D12 shader artifacts

Choose the native shader target independently of the CPU compiler backend:

```powershell
hue shader material.huesl --backend d3d12 --dxc C:/path/to/dxc.exe --out material.hdx
```

The compiler composes and validates the same HueSL source and draw layout as its SPIR-V path, normalizes vertex clip Y in typed IR, lowers supported reflected resources to shader-model 6.0 descriptor tables, and compiles both stages using the installed absolute DXC executable. HDX1 carries exact bytecode extents, ABI layout ID and draw bindings; the JSON records source-graph and DXC executable/companion DLL hashes. Missing tools, unsupported compute/mesh entries, invalid source, or invalid containers fail before replacing a previous artifact. D3D12 uses the current 4096 buffer/4096 texture/2048 sampler table ABI. Vulkan remains the default shader command. No HLSL or DXC is needed in the shipped game.

## Allocation-free external freestanding targets

An external target may specify the exact named target and an explicit
freestanding environment. This first mode supports pure verified Hue code
and a separately supplied, trusted startup/runtime object; it is not a
generic proprietary SDK integration. The example configuration below is
illustrative: supply actual compatible tools/objects and board-specific
linker arguments locally.

```toml
format = 1
name = "MockBoard"
arch = "x86_64"
abi = "sysv64"
data_layout = "lp64-le"
os = "none"
environment = "freestanding"
backend = "c"
capabilities = []
entry = "vendor-main"
entry_symbol = "board_main"
[toolchain]
cc = ["clang", "--target=x86_64-unknown-none-elf", "-ffreestanding", "-fno-builtin", "-fno-pic", "-fno-stack-protector"]
linker = ["ld.lld", "-m", "elf_x86_64", "-static"]
startup = ["startup.o", "runtime.o"]
link_arguments = ["{startup}", "{objects}", "-o", "{output}"]
```

With `[targets]` mapping `MockBoard` to this manifest, run
`hue verify . --target MockBoard --audit --json` or
`hue build . --target MockBoard --out board.elf`.
`#[target(Freestanding)]` and `#[target(MockBoard)]` select the declared
environment and name independently; `#[target(X86_64Qemu)]` remains the
specific built-in boot recipe. Ordinary Hue `fn main() -> i32` is directly
exported as the configured entry symbol. The startup defines the real
entry point, stack and any runtime setup. Clang must report a freestanding
C implementation. The final output must be a little-endian executable
ELF64 for the selected ABI, with no dynamic loader, dynamic segment or
unresolved global/weak symbols.

The driver cannot prove external startup correctness, board boot behavior,
or runtime primitive contracts from an object. Allocate-through-provider,
foreign SDK imports/exports, native source/libraries, opaque indirect calls,
math runtime dependencies, and ordinary hosted output are not supported in
this mode. The existing audited hosted SDK route remains unchanged. Native
SDK operations need an independently reviewed capability and memory
contract; granting a heap flag is not a substitute. No actual Nintendo or
other proprietary console SDK is implied.

### Explicit reviewed native provider leaf (conditional)

An allocation-free external freestanding profile is pure Hue unless it
declares one narrow reviewed provider boundary. This is a target author
assertion about a pinned precompiled native object, not verification of
the object's implementation. Existing strict project
`build.heap = "forbid"` rejects reached native trust, including this
boundary; ordinary implicit external no-heap policy remains unchanged
unless this exact opt-in is present and its entire reachable graph
passes the conditional bridge checks.

The first contract is intentionally limited to a synchronous initialized
caller-owned mutable byte slice, returning its written prefix length.
For example a custom registered module `device.hue` may contain:

```hue
pub provider Storage {
    fn read(out: &mut [u8]) -> usize ens: [result <= out.len()];
}
trusted ffi fn device_copy(out: &mut [u8]) -> usize
    ens: [result <= out.len()] effects: [Write(out)];

#[target(MockBoard)]
impl Storage {
    fn read(out: &mut [u8]) -> usize { device_copy(out) }
}
```

The rest of the application can import `device::Storage` normally.
The target manifest explicitly registers this exact module and its
single reviewed native leaf:

```toml
[modules]
device = "device.hue"
[reviewed_provider]
module = "device"
provider = "Storage"
method = "read"
symbol = "device_copy"
object = "provider.o"
blake3 = "<actual 64 lowercase hexadecimal BLAKE3 digits of provider.o>"
contract = "write-buffer-noalloc-v1"
```

These fields do not grant permission to another function, capability,
module, object or target. The digest placeholder is illustrative and
must be replaced with the actual object's digest. The object must be
a regular file no larger than 16 MiB, a matching little-endian ELF64
relocatable with exactly its one strong global function symbol and
no unresolved global or weak symbols. It is read and checked only
when that native leaf is reachable. The compiler snapshots the exact
pinned bytes; the linker receives the checked snapshot and checked
startup snapshots, not re-opened mutable input paths. A competing
startup definition or malformed final static ELF is rejected.

Hue verifies the wrapper's typed interface, lifetime, bounds,
requirements and return guarantee subject to the explicit native
contract. The native declaration must be private, plain allocation-free
`fn`, exactly one `&mut [u8]` argument, `usize` return, no extra
requirements, exact length guarantee and only `Write(out)` permission.
Its one allowed native edge is a direct call from the selected
implementation in the same registered module. Unknown native code,
other direct foreign paths, function references to the provider
method or leaf, indirect calls, callback/handle/allocator protocols,
exports, inline native code, unchecked trusts and heap operations
remain rejected. The graph admission verifies actual direct trust
witnesses and propagated conditional assumptions; proof summaries
remain conditional and never authorize independently verified
optimizations on the basis of native assertions.

The native object must not allocate, deallocate, retain caller
storage, escape pointers, unwind, perform callbacks/reentry or
access unrelated application state. These native behavior assertions
are **trusted**, not established from a BLAKE3 digest or ELF symbol
table. Startup and the selected compiler/linker remain separately
trusted external inputs. This interface is not a general SDK
permission, a filesystem handle interface, a thread scheduler,
or a cryptographic-entropy guarantee. Existing standard providers and
allocation markers remain unchanged. No actual proprietary console
SDK is claimed.


### Optional compiler-owned static slots (no host heap)

A pure external freestanding ELF LP64 profile can opt in with
`capabilities = ["static_slots"]` instead of the default empty list. This is
not the `heap` capability, an arbitrary native allocator ABI, or a way to
allow a reviewed SDK object. Supply a root `#[allocator(selector)]` and an
independently verified ordinary Hue selector as described in
[ALLOCATOR_SELECTION.md](ALLOCATOR_SELECTION.md). The compiler owns the static
backing: 64 slots per selector, at most 64 bytes per slot and alignment at
most 16; each pool has independently tracked occupancy. An ordinary inline
or data-stack value does not allocate a slot. Explicit `@fn` and fallible
owner operations still expose the allocation permission. Nonempty growth
preserves the issuer and failure preserves the original owner; destruction
returns storage to its issuer, not the current lexical allocator.

The C target must support lock-free 64-bit atomics. Generated static pools
need only the approved startup memory routines, not a hosted malloc,
realloc, free, or an atomic runtime library. Foreign code, indirect dispatch,
hosted containers and math runtime dependencies remain excluded from this
first slice. Explicit `build.heap = "forbid"` still rejects reached allocation
operations even when static_slots is enabled. Without the capability, the
existing allocation-free audit remains unchanged. This mode currently uses
the external C backend; hosted C/Cranelift and the built-in firmware target
keep their existing slot implementations. It is not a certification of any
proprietary SDK or board.
