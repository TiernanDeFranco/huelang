# Text layout

The `std::render::text` module re-exports the layout API from
`std::render::font`. It bakes a Windows TrueType or OpenType face
once. The atlas contains printable ASCII plus requested UTF-8 scalars.
`draw` keeps the fast single-line path. `draw_layout` adds word wrapping
and alignment without allocating during a frame.

```hue
let mut metrics = font::Metrics { width: 0.0, height: 0.0 };
status = font::measure_layout(face, text.bytes(), 1.0, 280.0, &mut metrics);
status = font::draw_layout(batch, face, text.bytes(), 24.0, 32.0, 1.0,
    280.0, font::align_center(), &color);
```

`max_width` is output pixels. Zero disables wrapping. The layout pass handles
UTF-8, CRLF, newlines, spaces, tabs, kerning and missing glyph fallback.
Alignment is left, center or right. Measurement and drawing use the same line
walk, so the reported dimensions match the submitted quads.

A primary face can borrow a fallback face from the same device.

```hue
status = font::set_fallback(primary, symbols);
```

Fallback faces stay alive until the primary is closed. The draw batch may
switch atlas spans when a fallback glyph is used. This costs one span per
atlas transition and keeps glyph textures separate.

The atlas path uses scalar lookup and pair kerning. A tab advances one
space. Select a prepared run for script shaping and bidirectional text.
Both paths use a single coverage channel for tinting.

## Prepared complex text

On Windows, prepare a complex run once with Uniscribe. This path rasterizes the
run into an RGBA texture and reuses it through the ordinary sprite batch. It
supports Arabic joining and common Latin ligatures through the installed font
stack.

```hue
let shaped = text::prepare@(device, "Segoe UI".bytes(),
    "سلام fi".bytes(), 32.0, &mut status);
if status == 0 {
    status = text::draw_shaped(batch, shaped, 24.0, 96.0, 1.0, &white);
}
```

Call `text::dispose_shaped` while the device is live. Call `text::close_shaped`
afterward. Closing CPU state never touches the GPU texture, so it is safe after
device shutdown, although undisposed textures are reclaimed by backend teardown.



### Native provider availability

On Windows `font::available@()` checks once whether the system DirectWrite
provider and its factory symbol are available. This is a fallible platform
probe, not a guarantee that any specific font bytes are valid; all `load`
and `load_bytes` statuses must still be handled. Native C consumers of the
same std atlas provider remain internal to their applications. PerroC's
normal generated native runner verifies authored Fredoka font assets in
loose and source-free packed scenes, both Vulkan binding modes and both
compiler backends; two retained atlas uploads over three frames and explicit
missing-font refusal. No per-frame availability probe or font allocation.
