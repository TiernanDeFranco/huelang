# Sampled target depth

An ordinary color target can now opt into a sampled depth attachment:

    let mut scene: target::Target = 0;
    let mut color: render::Texture = 0;
    let mut depth: render::Texture = 0;
    status = target::create_with_depth@(device, 1024, 1024, 1,
        target::format_rgba8_srgb(), &mut scene, &mut color, &mut depth);

Begin/end the target normally; select a depth-writing raster state for the first
pass. The device retains the actual depth image between frames, and performs
attachment→shader-read and shader-read→attachment transitions. The image is
in the same generation-checked sampled texture pool as ordinary textures.
For now a nearest noncomparison sampler and texture_2d<f32> can read depth
from the R channel. Sampling before the first completed target pass or while
the depth target is attached is rejected. The target owns both returned handles;
destroying either directly is invalid. Destroying the target invalidates both,
and device shutdown releases depth exactly once. Old target backend ABI v1
remains supported and returns unsupported for the new v2 optional operation.
The existing private depth path keeps discard-on-end behavior; only opted-in
sampled depth is stored. Depth-only rendering, comparison sampling and explicit
shadow filtering/pipeline bias remain separate features, not silently assumed.

## Native verified Dec29

tests/native/render_depth_gpu.c: real depth-writing geometry produces center
depth0 (sample red0), clear edge depth1 (red255). Reusing and clearing target next
frame produces both red255. Both bindless and forced fallback identical. Rejects
uninitialized, active depth feedback and direct destroy; recreates a sampled
depth target, then shuts down without explicitly destroying it, with no Vulkan
validation errors. Existing indexed target pixel hash 0f80fda1ecd27e79 still
matches both modes. Legacy target provider mock passed with unsupported new
operation, zero out handles and ordinary old operation unaffected. Strict C11
Wall/Wextra/Werror. Hue example render_sampled_depth compiled and ran one actual
frame in each of C/Cranelift release × bindless/fallback using copied live std and
shader-capable compiler. Sequential early exits avoided the verifier's 4096-state
budget. Prior calibration lookup warning persists independently.
