# 2D, 3D, and text with Hue

This Windows example records a native frame through `std::render::batch`. The
left panel submits a near cube before a far cube to show depth ordering. The
right panel draws an RGBA8 sprite, the built-in 5×7 bitmap font and a
file-loaded font. The [canvas shader](../../std/src/render/shaders/canvas.huesl)
is compiled from [HueSL](../../docs/HUESL.md) during the Hue build.
See [main.hue](src/main.hue) for the frame loop and the
[batch API](../../std/src/render/batch.hue) for drawing and lifetime rules.

## Use a font file

The demo uses Segoe UI from `C:/Windows/Fonts/segoeui.ttf`. To try another
TrueType or OpenType face, change the path passed to `font::load@` in
[main.hue](src/main.hue) and rebuild. Choose a face with glyphs for
`Café 4,20 €` to see the accent and euro sign.

```hue
let sample = "Café 4,20 €";
let face = font::load@(device, CStr::literal("C:/Windows/Fonts/segoeui.ttf"),
    42.0, sample.bytes(), &mut status);
```

The [font API](../../std/src/render/font.hue) prepares printable ASCII plus
the sample's other characters once, before the first frame. The demo calls
`font::measure` once to fit the text to the panel. Each `font::draw` appends
glyph quads to the same batch as the sprite and cubes. Keep the face alive
through submission, release its texture with `font::dispose` between frames,
and call `font::close` to free its CPU storage.

## Build and run

Build from the repository root with a Vulkan 1.3 SDK and a checkout-built Hue
compiler.

```powershell
hue build examples/render_scene --c-include "$env:VULKAN_SDK/Include" --c-library-path "$env:VULKAN_SDK/Lib" --out target/render_scene.exe
./target/render_scene.exe
```

Escape closes the window. Resize to check layout scaling. Set
`HUE_RENDER_FALLBACK=1` to force reflected bindings and
`HUE_RENDER_TEST_FRAMES` to stop after that many presented frames.
