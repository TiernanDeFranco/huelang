# Two disjoint native objects

The host owns both initialized `State` objects, supplies distinct aligned addresses, and keeps them alive and free from conflicting access for each complete call. Hue verifies the typed exports under the explicit requirements and checks them at Hue call sites. Native caller promises remain conditional and visible to the audit.

The first export reads the peer's value and updates the owner's real object. The second updates both separate objects. A false assertion, same-address Hue call, stale assertion after mutation, or missing permission/initialization/separation must fail verification. This is not permission to expose raw pointers to arbitrary scripts or to bypass a runtime lifetime guard.

Run `hue build examples/disjoint_native_objects/main.hue --backend c --out example.exe`, execute, and repeat with `--backend cranelift` and `--release`. All four builds passed on Windows x64; verify with `hue verify examples/disjoint_native_objects/main.hue --audit --json`.
