# Use a native library from a Hue bundle

Run `hue bundle --release` with the pinned APE toolchain. The Hue program
uses the existing `use C` and `trusted ffi` boundary; no library loader API
or C headers are required in Hue. The C bridge is compiled into the bundle.
The plug-in is built separately for each host:

- Windows: `gcc -shared -O2 plugin.c -o plugin.dll` (x64 MinGW).
- Linux: `cc -shared -fPIC -O2 plugin.c -o plugin.so` (x64 native compiler).

In a directory you trust, put the matching plug-in next to
`target/hue/release/bundle_library.com` and run the bundle from that directory.
On Linux use `bash ./bundle_library.com` if no APE loader is registered.
Both builds return success only when the real native call returns 15.5.
A missing library or export reports an error and exits nonzero.

With the pinned Cosmopolitan 4.0.2, Linux dynamic loading may invoke a
native `cc` to build its helper on first use. On Linux hosts without that
prerequisite, statically include portable C source instead of relying on
runtime library loading. The bundle doesn't include or distribute the native
plug-ins. Only load trusted libraries; the loader does not verify signatures
or isolate native code. macOS isn't part of Hue's current bundle target.
