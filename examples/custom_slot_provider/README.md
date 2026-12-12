# Custom fixed slot provider

A project can use a local Hue allocation policy over the compiler's fixed
slot backing. The example admits just two slots. A third live allocation is
refused; releasing an owner in a nested Refuse scope makes that slot available
again. The live record keeps its contents when the other slot is reused.

    hue check examples/custom_slot_provider
    hue build examples/custom_slot_provider --backend c --out slots.exe
    hue build examples/custom_slot_provider --backend cranelift --out slots.exe

The same policy can run without a hosted heap. Put this `hue.toml` beside
`main.hue` and run `hue build` to build the example for QEMU:

```toml
name = "custom_slot_provider"
entry = "main.hue"

[build]
target = "x86_64-qemu"
heap = "allow"
```

Allowing allocation leaves this firmware on its declared static slot policy.
The `embedded` preset forbids allocation unless overridden. See
[firmware builds](../../docs/NATIVE_BUILD.md#freestanding-firmware-x86_64-qemu)
for the QEMU command.
