# Mock vendor SDK

Build one application with two platform modules and three native units.
Use a GNU-compatible GCC and G++ pair plus Clang on PATH. Run from this directory.

```sh
hue verify . --target windows-vendor.toml --audit --json
hue run . --target windows-hue.toml
hue run . --target windows-vendor.toml
```

On Linux x86-64 use `linux-hue.toml` and `linux-vendor.toml`.
For explicit output paths, use `hue build . --target windows-hue.toml --out demo.exe`.
Read `demo.exe.hue/hue_bridge.h` for the checked C11/C++17 interface.

| File | Role |
| --- | --- |
| [main.hue](main.hue) | Import the header, call C, supply a synchronous callback and export `game_main`, `hue_cpp_tick` and `hue_sum_packet`. |
| [hue.toml](hue.toml) | Review the effects of seven generated bindings without copying their signatures. |
| [vendor_sdk.h](vendor_sdk.h) | Define the ABI, callback typedef, packet constant and opaque handle. |
| [vendor_sdk.c](vendor_sdk.c) | Acquire, read and release the handle. Call a Hue function pointer and pass a packet by value. |
| [vendor_sdk.cpp](vendor_sdk.cpp) | Adapt a class through two C symbols. Call Hue, dispatch to a scoped native callback, and translate exceptions to a status. |
| [vendor_startup.cpp](vendor_startup.cpp) | Invoke the exported Hue entry through its generated declaration. |
| [desktop.hue](desktop.hue), [simulator.hue](simulator.hue) | Implement the target-selected platform ID for the same trait contract. |

Expect exit 0 from each binary. Hue starts the first and the C++ host starts the second.

```text
handle=33
platform=1 callback=12 roundtrip=33 caught=-901 packet=34
```

```text
vendor startup
platform=2 callback=12 roundtrip=33 caught=-901 packet=34
```

For automatic startup use the Hue-owned target with `entry = "c-main"` and
`entry_symbol = "game_main"`. Expect the platform 1 line alone.

See [external targets](../../docs/EXTERNAL_TARGETS.md) for the manifest, generated files,
cross-compilation and trust rules. This example uses only the mock API.
