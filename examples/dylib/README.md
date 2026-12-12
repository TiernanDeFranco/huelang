# Runtime plugin example

See [the native loader guide](../../docs/DYLIB.md) for the commands and
trust requirements. Build `main.hue` as the host and `plugin.hue` separately
as a native dynamic library. Run in the directory containing `plugin.dll`
or `plugin.so`. The [adapter](adapter.c) borrows the module for one typed
call and never returns a raw function pointer.
