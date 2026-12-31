# Loading a native plugin at runtime

Use `std::dylib` when the program chooses a **trusted native file** at runtime.
A normal [`.huelib` dependency](HUELIB.md) is different: the build picks its
target slice and links it. The loader does not accept `.huelib` archives,
static libraries or APE bundles. A plugin compiled by Hue uses the same C ABI
as another native plugin; the compiler version is not a compatibility check.

Opening a file can execute plugin and dependency initialization code, even if
you never resolve a symbol. This is not a sandbox or a way to inspect untrusted
files. Use a path and dependencies you control. The [loader](../std/src/dylib.hue)
and calls through the [example adapter](../examples/dylib/adapter.c) are
explicit native trust boundaries. `hue verify` reports conditional verification;
`hue build --deny-trusted-c` rejects these calls.

## Example

In a fresh working directory, copy `main.hue`, `plugin.hue` and `adapter.c`
from [examples/dylib](../examples/dylib). Use a Hue distribution with this
stdlib, or set `HUE_STD_PATH` to the absolute path to this checkout's
`std/src`. Build the host before the plugin:

```text
hue build main.hue --out host.exe
```

The host compiles without the plugin or an import library. Choose **one**
matching command:

```text
# Windows x64
hue lib build plugin.hue --kind dynamic --out plugin.dll

# Linux x64
hue lib build plugin.hue --kind dynamic --out plugin.so

# macOS Apple Silicon (C host backend)
hue build main.hue --backend c --out host.exe
hue lib build plugin.hue --kind dynamic --out plugin.dylib
```

Run `./host.exe` from that same directory. The host resolves `transform`,
checks for an absent export and calls the known `int32_t transform(int32_t)`
function with 17. Exit 0 means it got 42. Exit 10 means opening failed, 11
means symbol checks failed, and 12 means the typed operation failed.
Only the producer needs the toolchain to make the shared library. The native
host does not invoke a compiler when it loads the finished plugin.

## Handle and symbol rules

```hue
use std::dylib::{open, has, close};
use std::ffi::CStr;

@fn inspect(path: &CStr) -> i32 {
    let mut status: i32 = 0;
    let library = open@(path, &mut status);
    if library.is_null() { return -1; }
    let found = has@(library, CStr::literal("transform"));
    close(library);
    found
}
```

- `open@` requires an explicit path, absolute or beginning with `./`.
  Use a full filename and extension. A relative path uses the current working
  directory, not the executable directory. Windows accepts UTF-8 drive-rooted
  paths or explicit relative paths, resolves a full path, then searches the
  plugin directory and System32 for dependencies. The POSIX adapter passes
  path bytes to `dlopen` with `RTLD_NOW | RTLD_LOCAL`; the host loader
  resolves dependencies. A bare filename is rejected instead of searching
  by library name. The status functions are `ok()` (0), `invalid_path()`
  (1), `open_failed()` (2), and `out_of_memory()` (3, wrapper allocation).
- `has@` returns 1 for a non-null resolved address and 0 otherwise. This
  does not prove the symbol's type, origin, ABI, effects or compatibility.
  The typed example uses an explicit trusted import with
  `BorrowHandle(handle, close)`. Only the app's reviewed C code does the
  exact-signature cast. No function pointer enters Hue or survives the call.
  An adapter must not keep pointers, callbacks or outstanding work past their
  lifetime. Never call through an unverified signature.
- `close` drops one load reference and invalidates all Hue aliases. The
  checker rejects a nullable or released handle (HUE-F014), and a live
  handle left unclosed on a normal return or stored in an aggregate (HUE-F015).
  Each successful open has a fresh wrapper, even for a repeated load of the
  same module. The OS may keep the module resident. The wrapper is consumed
  even when an OS unload fails; this API does not report that OS status.
- Windows x64, Linux x64 and Apple Silicon are tested native hosts. Linux tests used
  Ubuntu 24.04 with glibc's integrated loader functions; other hosts may need
  an explicit `#[link(dynamic("dl"))]` in the project root. The POSIX source
  includes an Apple branch. Native Apple Silicon C development and release
  hosts have now been verified with actual Hue-built arm64 Mach-O dylibs,
  including relative/absolute paths in a Unicode directory, missing/empty
  symbols, independent repeated opens and the known typed C ABI call. This
  does not claim ARM Cranelift.
  Freestanding builds and [APE](APE.md) reject reachable calls to this hosted
  API. APE's bundled native libraries use a different adapter.

## Regression checks

Run `cargo test --test dylib`. To include the native plugin matrix, set
`HUE_TEST_PORTABLE_CLI` to the current packaged Windows CLI (Linux uses the
local CLI by default) and run
`cargo test --test dylib -- --include-ignored`. The test builds real shared
libraries, checks missing files and symbols, handles two loads independently,
and executes C and Cranelift hosts in development and release profiles.
On Apple Silicon use `cargo test --locked --test macos_native_dylib -- --ignored`.
That native C matrix builds both host profiles before the plugin exists,
checks `otool -L` has no plugin load dependency, builds the trusted local
Hue dylibs, and executes with the private source/cache and generated headers
removed. Replacing the plugin with a different fixture lacking `transform`
is detected at runtime; removing it is also detected. The source-free typed
call returns 42 from 17 and the independent second reference survives closing
the first. No external plugin or untrusted native code is loaded.
