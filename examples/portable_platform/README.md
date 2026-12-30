# Typed platform adapters (host-only stubs)

This example selects one application adapter at compile time. A real platform provider can replace a stub module and supply a licensed local SDK target description. These configurations are **host-only fixtures**, not Nintendo, Xbox or PlayStation SDKs or actual console ABI descriptions. The raw input representations are deliberately hypothetical and demonstrate differing device types, not vendor declarations.

On Windows x86-64 with GCC on PATH:

```sh
hue verify . --target desktop-windows-stub --deny-trust --deny-unchecked
hue run . --target desktop-windows-stub
hue run . --target switch2-windows-stub
hue run . --target xbox-windows-stub
hue run . --target ps5-windows-stub
```

Use `*-linux-stub` on Linux x86-64. Every adapter returns the same verified portable game action, so the program exits zero. Each raw API remains distinct; the desktop adapter exposes keyboard/mouse and gamepad, while the other adapters expose hypothetical distinct controller-only features. `platform::keyboard_mouse` cannot resolve against a controller-only target. `Window` is a concrete alias of the selected adapter's associated type; `run<P: Platform<Window>>` specializes statically. The trait's methods must explicitly be public for other modules. The portable action interface is opt-in, not a lowest-common-denominator constraint on the raw API.

`hue build . --target xbox-windows-stub` selects the declared local TOML whose name matches the alias. Artifacts from different target names are kept in separate output directories. Real vendor adapters will require validated architecture/ABI support and the licensed linker/compiler and headers. Hue currently accepts Win64/SysV x86-64 external C targets; these mocks do not implement ARM64, console graphics, controller drivers or SDK packaging.

For an installed portable Windows Hue package, if system GCC is unavailable,
point the `cc` and `linker` command-prefix arrays in a local copy of the target
manifest at the bundled `clang.exe` with `--target=x86_64-w64-windows-gnu`.
The native integration gate supports `HUE_TEST_EXTERNAL_CC` for that driver;
it does not require modifying the committed fixture manifests.

Each profile also declares custom `features`. The game directly checks raw
keyboard/mouse, motion, analog trigger or touchpad input with `#[feature(...)]`
blocks in `main.hue`. Only the selected declarations and imports exist in the
compiled project; the core `run` still uses the optional portable action map.
