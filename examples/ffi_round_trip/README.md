# C callbacks and a Hue export

`bridge.h` supplies a function-pointer type and two C interfaces. The first calls a Hue callback. The second calls the Hue definition exported as `hue_on_ready`. On Windows it also resolves that name through the executable's export table. The program exits successfully when both paths return their expected values.

```text
hue build examples/ffi_round_trip --backend cranelift --out round_trip.exe
```

The imported callback contract gives C permission to call `choose` during the boundary call. Hue verifies `choose` and the `ready` definition independently. The C bridge itself remains a reported trust boundary. [FFI rules](../../docs/FFI.md)
