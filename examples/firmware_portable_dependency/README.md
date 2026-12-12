# One source package for hosted and embedded builds

`packet::lib::decode` handles bytes already in memory. The same package exports
`load_file`, which gets bytes from `std::fs` and passes them to the decoder. The
firmware calls only `decode`, so the file-loading path and its platform C
sources are not linked into the image.

    hue check examples/firmware_portable_dependency
    hue build examples/firmware_portable_dependency --out decode.bin
    qemu-system-x86_64 -display none -serial stdio -monitor none -no-reboot -device isa-debug-exit,iobase=0xf4,iosize=0x04 -kernel decode.bin

The image prints `HUE BOOT OK`. See the [QEMU firmware guide](../firmware_qemu/README.md)
for the emulator's exit codes.

Replacing the firmware's entry with this produces `HUE-PKG004` and a source
trace from `main` through `load_file` to `std::fs`:

```hue
use packet::lib::load_file;
use std::ffi::CStr;

@fn main() -> i32 {
    load_file@(CStr::literal("packet.bin"))
}
```

The check follows reachable Hue functions, function references and trait
witnesses. The executable entry, allocator selectors, and native exports are
roots. Checking a source library treats its own runtime functions as roots
because a downstream executable can call into it. An ordinary Hue `export`
from a dependency is not a native export and does not keep its body alive.

Literal false branches do not make a body reachable. Other branches are
conservative: a conditional call in a helper counts even when one particular
caller passes `false`. When application or dependency code refers to the filesystem API, an indirect
call or opaque foreign boundary cannot prove this capability absent. The check
does not change the firmware linker restrictions on foreign source files or
native libraries. This policy currently applies to `std::fs` only; it does not
add runtime stubs or suppress verification errors in unused functions.
