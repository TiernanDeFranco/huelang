# Offscreen render targets

`std::render::target` adds an optional offscreen color target to the core RHI.
The core backend ABI stays unchanged. A backend advertises the extension table
through `rhi_extensions`, so existing custom backends continue to work.

```hue
use std::render::target;

let mut target: target::Target = 0;
let mut target_image: render::Texture = 0;
status = target::create@(device, 1280, 720, 1,
    target::format_rgba8_srgb(), &mut target, &mut target_image);

if status == render::ok() {
    status = render::begin_frame@(device);
}
if status == render::ok() {
    status = target::begin(device, target, 0.02, 0.03, 0.05, 1.0);
}

// Record ordinary render::set_pipeline, push_constants and draw calls here.

if status == render::ok() {
    status = target::end(device);
}
if status == render::ok() {
    status = render::end_frame(device);
}
```

The returned texture handle can be passed to a later draw in the same frame.
The backend inserts the color-image transition needed between the target write
and the sampled read. The target is single-sampled RGBA8. The current Vulkan
backend keeps sampled usage enabled for every target so it can become a
post-process input without reallocating. `sampled` remains a backend hint.

Vulkan reuses the surface color format so an existing graphics pipeline is
compatible with the target. Request the matching sRGB or UNORM variant.
An incompatible color space returns `render::unsupported()`.
CPU readback uses a caller-owned byte slice and temporary staging storage.
The slice must hold at least `row_pitch * height` bytes, and `row_pitch` must
be at least `width * 4` and a multiple of four. The current safety cap is 256
MiB. Padding bytes after each row are left untouched.

```hue
status = target::readback@(device, target, &mut pixels, 5120);
// Alternatively save one frame from the idle offscreen target.
status = capture::save_bmp@(device, target, 1280, 720, CStr::literal("frame.bmp"));
```

Readback synchronizes the device. Use it between frames for screenshots,
tests and tools. `target::destroy` releases both the target and
its texture between frames.

Target color images use the active swapchain format so one graphics pipeline
can render both the window and an offscreen target. The current Vulkan backend
supports RGBA8/BGRA8 UNORM or SRGB swapchain formats; the target color-space
request must match the active swapchain and mismatches return `unsupported`.
Each target owns a private depth image using the device depth format; it is
transitioned once from `UNDEFINED` to `DEPTH_STENCIL_ATTACHMENT_OPTIMAL` and
cleared at target begin.
Sampling the target texture while that target is active is rejected before a
Vulkan draw is recorded. Destroying the returned texture directly is also
rejected until the owning target is destroyed.

Backends without this extension return `unsupported`. The extension does not
change bindless or auto-bind resource selection.

## Canvas color attachment contract

The existing `batch::open` / `batch::open_native` choose the provider's
default attachment (ordinary Metal offscreen devices default to RGBA8 UNORM;
window devices use BGRA8 sRGB, matching the linear fragment-output contract).
Use `#batch::open_canvas_target[device, shader, target::format_rgba8_srgb(), &mut status]`
or `batch::open_native_target` with the corresponding native stages for a
specific RGBA8 UNORM or sRGB target. Both canvas raster pipelines use that
attachment. Unsupported formats and providers fail rather than coercing it.
The batch takes linear RGBA values in either case; sRGB conversion is performed
by the actual attachment, with linear blending and unchanged linear alpha.
Readback retains encoded sRGB byte values; a sampled sRGB image decodes to
linear. Existing Vulkan surface-format restrictions remain unchanged.

## Optional R8 color-only targets (target extension ABI 3)

Check `target::capabilities(device)` for `target::capability_r8_color_only()`
before requesting `target::format_r8_unorm()`. Legacy target ABI 1 and 2 and
providers without this actual capability return zero; requests are unsupported,
not silently converted to RGBA. ABI 3 adds two read-only queries, feature bits
and exact target color format (unknown target returns UINT32_MAX). The outer
backend ABI and the existing target table prefixes are unchanged.

A supporting provider creates a native one-byte normalized red color target
without a depth attachment. Its raster pipeline must disable depth testing and
writes. `create_with_depth` does not support R8. The color fragment still has the
existing vec4 interface; the attachment stores only R. Readback accepts pitches
of at least width bytes, including odd pitches, and preserves padding. The
RGBA-only BMP exporter rejects R8; use the raw one-byte readback. The
provider validates actual format, extent and destination size. Legacy RGBA
pitch, depth and clear behavior remains unchanged. Vulkan advertises this capability only when the selected physical device
supports optimal R8 color attachment, sampled+linear-filtered reads and
transfer-source use, including single-sample combined image usage. R8 is
a color-only native image; no private depth image or depth barrier is created.
Sampling before the first stored pass or while the image is actively attached
is rejected. The same native image is sampled through ordinary reflected
texture binding in both descriptor modes. D3D12 separately requires the selected adapter's typed R8 Texture2D,
render-target, shader-load and filtered shader-sample feature support. It
allocates one native R8 texture, binds no DSV and uses a depth-disabled
R-only PSO. Nonopaque blending additionally requires the format's explicit
blendable capability, not implied by color attachment support. Ordinary
texture owner/state checks reject pre-store and active
sampling; readback uses native copyable footprints and copies only the one-byte
color rows. Metal still returns zero until its native R8 path is implemented
and tested.

## Explicit attachment operations (optional target ABI 4)

`target::begin_pass(device, target, &AttachmentPass{...})` requests
`attachment_omit()`, `attachment_clear()` or `attachment_load()` for each
attachment. Every included attachment must be stored by the provider at pass
end. Clear values are used only by CLEAR and must be normalized. LOAD requires
the actual prior stored contents; it must not silently clear or substitute a
different resource. A rejected begin leaves the frame open for another pass.
The ordinary `target::begin` retains all legacy clear behavior.

The initial explicit pass contract is intentionally constrained:

- Existing RGBA target created with sampled, exact D32: color OMIT and depth
  CLEAR requires `capability_depth_only_d32()`; color OMIT and depth LOAD
  additionally requires `capability_load_preserve()`.
- Same sampled D32 target: color CLEAR or LOAD with depth CLEAR or LOAD
  requires both capabilities. Providers verify real D32/sample allocation
  and prior stored contents, independently of the public color format.
- R8 color CLEAR or LOAD, depth OMIT requires R8 and load-preserve capabilities.
- All other pairs are invalid. Omitted attachments are not cleared, stored,
  transitioned, or marked initialized by the pass.

Depth-only pipeline format `format_depth_only_d32()` is a pipeline-only
sentinel, not an allocatable color format. With an imported HueSL depth-only
`DepthProgram` (a real void fragment), use
`#render::depth_pipeline[device, program, &state, &mut pipeline]`. It selects
only the depth-specific shader fields for the compile-time backend; it does
not accept the ordinary color `Program` or supply a runtime fallback. Check
the returned status and capability before using the pipeline. A real vertex
and fragment stage, depth comparison enabled and opaque blend are required. Shader compilation
and native depth-only implementation are separate milestones: this ABI
definition alone does **not** advertise support for either advanced capability
on stock providers unless the selected native backend implements them. Nested
ABI 1–3 tables and old target calls remain valid.

Vulkan's optional ABI 4 supports real depth-only rendering with no color
attachment and a sampled D32 target on a selected physical device supporting
single-sample optimal D32 depth attachment and sampled image in combination.
R8 load-preserve also uses the selected format capability. The immutable
capability snapshot avoids querying the physical device between passes. Actual
attachment layout is tracked separately: omitted color remains undefined until
stored, and LOAD is rejected until that same attachment has been stored. The
ordinary target color and sampled depth handles identify the original images;
no temporary depth is allocated. The same-target feedback guard and the color/
depth owner layout checks reject sampling active or undefined attachments. A
real void fragment stage (including discard) executes in the depth-only
pipeline; no color attachment or blend target is declared. A later RGBA pass
can load the same D32, and a separate half-resolution R8 pass can read the
stored depth in between, all in one command stream.

D3D12 ABI 4 uses the same explicit operations with an actual R32_TYPELESS
resource, D32_FLOAT DSV and R32_FLOAT SRV, subject to selected adapter support
for all three formats. The depth-only PSO has a real fragment stage and zero
RTVs; depth-only passes bind only the original DSV. LOAD emits no clear, and
omitted resources are not transitioned or marked initialized. Sampled D32
transitions between depth-write and shader-resource states on the same queue,
without duplication or a CPU roundtrip. The selected capability snapshot is
immutable for the device. Metal advanced attachment operations remain unsupported.

## Vulkan backend hook

The Vulkan implementation keeps target handles in a fixed 64-slot pool. Its
target image is also entered in the ordinary texture pool, so the texture
returned by `texture` passes through the normal descriptor heap and generation
checks. The image needs `COLOR_ATTACHMENT`, `SAMPLED` and `TRANSFER_SRC`
usage. The target pass uses dynamic rendering and transitions
`UNDEFINED`/`SHADER_READ_ONLY_OPTIMAL` to `COLOR_ATTACHMENT_OPTIMAL` before
the clear, then back to shader-read after the pass.

The native regression test renders the checkerboard shader into a target,
checks the feedback-loop guard, samples the target in a window pass, reads back
the target bytes and checks the center pixel. Build it with the same Vulkan and
GLFW dependencies as the sample. From the repo root on MinGW, with GLFW and
Vulkan on the compiler search path, run the following after building the sample.

```text
gcc -std=c99 -Wall -Wextra -pedantic -Istd/src/render/native tests/native/render_targets_gpu.c std/src/render/native/rhi_vulkan.c -lglfw3 -lvulkan-1 -luser32 -lkernel32 -lgdi32 -lwinspool -lshell32 -lole32 -loleaut32 -luuid -lcomdlg32 -ladvapi32 -o target/render_targets_gpu.exe
target/render_targets_gpu.exe target/render_quad/shaders
```

Append `--force-fallback` to the test command to exercise auto-bind descriptor setup.

`rv_t` carries `rv_target_t targets[64]`, `rv_target_t *target_active` and
`rhi_target_t target_active_handle`. The backend extension table is assigned
to `rhi_backend_ext_t.targets`. A custom backend can implement the same table
without including Vulkan.

