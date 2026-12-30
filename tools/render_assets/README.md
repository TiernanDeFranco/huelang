# Hue render assets

`render_assets.py` makes deterministic `.hue` modules for resources known at
build time. Image baking uses Pillow for decode and Lanczos mip generation.

```powershell
python tools/render_assets/render_assets.py image assets/ui.png src/assets/ui.hue
python tools/render_assets/render_assets.py image assets/ui.png src/assets/ui_bc1.hue --format bc1
python tools/render_assets/render_assets.py image assets/ui.png src/assets/ui_bc3.hue --format bc3
python tools/render_assets/render_assets.py glb assets/scene.glb src/assets/scene.hue
python tools/render_assets/render_assets.py pack assets src/assets/pack.hue
```

An image module exports `WIDTH`, `HEIGHT`, `FORMAT`, `SRGB`, `MIP_COUNT`,
`DATA_SIZE`, `bytes()`, `mip_offsets()`, `mip_widths()` and `mip_heights()`.
Format `0` is packed RGBA8, `1` is BC1 and `2` is BC3. Every payload is sRGB
and mips are concatenated largest to smallest. BC levels contain only the
required 4x4 blocks. Decode the PNG, JPEG or WebP once during the build.
Import the generated module and upload it between frames.

```hue
use pkg::assets::ui;
use std::render;
use std::render::image;

// Inside the setup function, with a live device
let mut texture: render::Texture = 0;
let pixels = ui::bytes();
let status = #image::upload[device, ui, &pixels, &mut texture];
```

Check `render::capabilities(device).bc_compression` before selecting BC data.
Use the RGBA8 variant on devices without BC support.

A GLB module exports typed `positions()` and `indices()` for the first primitive.
`pack` hashes each file and emits one byte array per unique content hash.
