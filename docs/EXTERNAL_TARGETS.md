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
vendor_handle_new = "@ effects: [Alloc, Acquire(vendor_handle_release)]"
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
Use `#abi[C]` on named Copy records. Ordinary exports must accept all ABI-valid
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

Select an explicit TOML file with `--target FILE` for one executable in a
`hue.toml` project. Paths in the target resolve relative to that file.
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

* Use `win64`, `llp64-le`, `windows` with COFF/PE64 or `sysv64`, `lp64-le`,
  `linux` with ELF64. `os = "none"` disables OS selection while retaining
  the declared hosted ABI, object format and runtime requirements. Other
  architectures, data layouts, runtimes and custom calling conventions need
  compiler support. External targets exclude APE, firmware, prebuilt host
  `.huelib` dependencies and Cranelift. `run` checks the host OS and architecture.
* `entry = "hue"` uses Hue's ordinary `main` and omits `entry_symbol`.
  `"vendor"` emits the export closure and requires a native startup file or
  adapter to call the named export. `"c-main"` generates a C `main(void)`
  that calls the specified `int32_t(void)` export. A compile-time type check
  rejects incompatible signatures. Avoid supplying a second main.
* `[modules]` maps a logical root to a Hue file. Application code can use
  `use platform::platform_id;` in all builds. The selected file must export
  that function. The fixture's ordinary `Platform` trait requires a result
  from 1 through 2 and the concrete `Device` implementation checks that
  contract. Selection happens during resolution with no runtime switch.
* Capabilities gate optional standard modules `io`, `fs`, `os`, `parallel`,
  `thread`, `compress`, `window`, `dylib` (also accepted as `std::io`, etc.).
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
