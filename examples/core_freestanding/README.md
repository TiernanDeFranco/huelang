# Freestanding core

This project checks a small native entry using only allocation-free, portable
`std` helpers. It requests no allocator or operating-system capability.

```text
hue check
hue build --out core.bin
```

The embedded preset selects the x86_64-qemu firmware recipe. The linked
image returns zero on success. See the [evidence](../../docs/FREESTANDING_EVIDENCE.md)
for the distinction between linking and booting.
