# AArch64 external C toolchain fixture

This is a **generic AArch64 ELF/AAPCS64 cross-build**, not a console SDK.
The small C adapter exists only to test the generated C header, return-by-value
record, LP64 scalar import, vendor entry symbol, and machine-checked ELF link.
It uses a minimal test runtime, not a general libc or hardware abstraction.

Set `HUE_ARM64_CLANG` to an actual Clang executable with AArch64 and LLD support
(e.g. the bundled compiler in a Windows Hue distribution). From this directory:

```sh
hue verify . --target arm64-stub --audit --json
hue build . --target arm64-stub --release --json
```

The expected output is `.output/arm64-stub/release/arm64_sdk_fixture`, an
AArch64 little-endian ELF64 executable. `hue run` intentionally refuses this
`os = "none"` target. The example's entry uses Linux AArch64 exit syscall 93
so a separately supplied Linux user-mode emulator can test its exit status;
the Windows build gate only validates the linked image and all its objects.
The fixture permits the heap capability for reviewed foreign calls, but its
minimal test runtime supplies no allocator and the example allocates nothing.

The ABI guard checks architecture, scalar widths/alignment, signed char and
little endian. The bridge includes C declarations and record layout assertions;
the external C compiler owns AAPCS64 register classification. The audit is
conditional because the C adapter is not verified Hue source. A real console
requires approved vendor SDK headers, ABI/toolchain, adapters, linker and
packaging, and testing on that hardware.
