# macOS native outline font provider

The existing `std::render::font` scalar-atlas API is available on hosted
macOS alongside Windows. Use ordinary `font::load@` for a local font path or
`font::load_bytes@` for private project bytes (e.g. a packed resource).
CoreText / CoreGraphics are linked only when that std module is reached.
The provider copies the bytes into its private native font, bakes, then
releases all native objects. No font registration, system-family substitution,
runtime compiler or third-party rasterizer is involved.

Admitted macOS fonts are single-face sfnt TrueType/OpenType outline fonts,
1..128 pixels, up to 64 MiB, printable ASCII plus unique extra scalars (512
entries total; extra input <=64 KiB). Native advance, ascent, descent and
leading determine the same shared layout. Grayscale outline coverage is
packed into the existing GPU atlas, not a built-in bitmap font. Legacy
horizontal OpenType version-0 format-0 kerning pairs are supported when present
and validated; other kerning formats and complex script shaping are not
implemented by this scalar atlas. The Windows Uniscribe shaping API remains
Windows-only. Collections, non-outline/color glyph raster, malformed tables
and resource limits fail explicitly or unsupported glyphs use the existing
prepared-face fallback policy; no automatic native system-face fallback.

`font::draw_layout_clipped` shares the same layout and rollback rules as
`draw_layout`, clipping each glyph's destination/UV together against an
explicit `[x,y,width,height]` rectangle without changing line breaks or
alignment. A narrow native CPU bake-validation entry is available to trusted
pack/build bridges without creating a GPU texture.

Native regression uses the installed macOS supplemental Arial.ttf as a local
test input; it is not distributed in the repository. The asymmetric L shape
proves coverage orientation independently against CoreText's real glyph
outline; native advances and legacy AV kerning are checked. Real offscreen
GPU dev/release fixtures load the exact font bytes using a static inclusion,
then render glyphs and clipping in automatic Tier 2 and forced direct modes.
A separate path fixture verifies native file load, missing path, prepared-face
fallback, wrapping, cycle and foreign-device rejection. No visible window
validation or full text shaping claim is made.
