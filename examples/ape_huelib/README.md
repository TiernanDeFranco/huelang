# A dynamic Hue library in a single Windows/Linux .com

Use a trusted **dynamic** `score.huelib` with this C ABI:
`int32_t score(int32_t n)` returns its input. You can prepare the native files
with the [`hue-lib-fixtures` developer tool](../../docs/HUELIB.md#windowslinux-portable-executable)
and use `hue lib pack` or its `--hue` option. In a scratch directory copy
`main.hue`, `bridge.c`, `hue.toml.in`
(renamed to `hue.toml`) and the resulting `dynamic.huelib` (renamed to
`score.huelib`). Run:

```text
hue bundle --release --out score.com
```

Move **only** `score.com` to another directory. Run it directly on Windows
or use `bash ./score.com` on Linux. The application succeeds when the loaded
function returns 42. The package, native sidecars and compiler are not needed
beside the executable. With Cosmopolitan 4.0.2, Linux may still need a native
`cc` in PATH to initialize its loader, and an executable temporary filesystem.

Hue embeds the Windows DLL and Linux shared object in read-only executable
data, respecting dependency target filters. No macOS library or Windows
import library is copied into the APE. The trusted bridge asks the generated
`hue_libraries.h` helper to materialize only the running host's slice in a
fresh temporary directory. After the last native call, it closes the handle
and removes the temporary file and directory. The script does not package
transitive system libraries, isolate native code, or verify C signatures.
Do not keep symbols or state alive past close. A crash may leave files behind.

The C bridge handles each calling convention explicitly. Do not replace it
with an untyped pointer cast. The package checksum is not a signature.
For a static, standalone APE use portable source compiled by Cosmopolitan;
a normal Linux or Windows archive is not a portable archive.
