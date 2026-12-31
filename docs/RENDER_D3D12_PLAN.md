# Native D3D12 candidate (Dec 29 2026)
A first-party provider belongs in Hue's std::render, not Perro. Perro supplies
HueSL shaders, scene/material/pipeline data and optimization policy.

## Evidence
- Existing Rust Perro executable on the AMD Radeon RX 7800 XT, the same authored
  10k moving-parent scene at 1920x1080 and deterministic 60 Hz: Vulkan main
  GPU 0.292 ms (mesh .202, post .055); DX12 main GPU 0.081 ms (mesh .045,
  post .034) in one 300-frame run, discard 30. No parity claim for both paths.
- Independent build-only probe uses a snapshot of the *actual* HueSL frontend
  (composition, compile-time constants, @draw packet lowering, Naga validation,
  specialization and per-stage compaction). Naga HLSL output plus installed
  Windows SDK DXC produced actual vs/ps DXIL for all four Perro shaders.
- Naga HLSL storage binding arrays currently panic in storage lowering. The
  fallback output can be mapped to D3D12 bindless descriptor tables using the
  original @draw slot/handle words (shader-read ByteAddressBuffer array t0
  space1, Texture2D array t0 space2, sampler arrays s0 space3/4). Descriptor
  table variants compiled for SM6.0, no runtime shader compiler. The prototype
  uses explicit HLSL post-processing, not a production backend lowering yet.
- Native Windows 10 reports SM6.5, resource binding tier3. SM6.6 direct heap
  indexing is not available with this installed runtime, so prefer descriptor
  table indexing on this system; optionally use SM6.6 when capabilities allow.
- Native D3D12 proof loaded actual generated present shaders as DXIL, allocated
  RGBA16F source + RGBA8 target, bound a descriptor table and root handle
  constant, drew fullscreen triangle, fenced and read back all 4096 pixels.
  Exact result [157,95,205,255], zero channel differences. This uses the
  production HueSL ACES present shader, not an authored substitute.
- Existing candidate native_d3d12_table_probe.cpp (build/run logs, generated
  hlsl/DXIL) is not yet the RHI provider or a Perro D3D12 benchmark.

## Production plan
1. Backend-specific shader artifact with compile-time DXIL bytecode and
   reflection; reuse checked HueSL module and @draw ABI, never runtime-compile.
   Implement output through Naga IR/HLSL lowering rather than unchecked textual
   replacement; check root constant offsets for matrices/padding/handles, test
   resource-only shaders, stage interfaces and all shader types.
2. D3D12 backend feature detection, device + DXGI adapter/swapchain, fences,
   command allocators and lists. Select via std::render backend or CLI, retain
   Vulkan race-free; unsupported capability returns clear error.
3. Descriptor heap tables for SM6.0+ tier, stable handle generations, separate
   typed descriptor classes, fences for logical retirement, bounded memory/page
   growth. SM6.6 direct heap optional and explicit; no silent resource fallback.
4. RHI parity: buffer/texture upload and deferred destruction, format-aware
   targets/depth, PSOs, push constants/root signatures, indexed/instanced
   draws, queries, capture, texture/sampler, compute where supported.
5. Source position conventions: normalize D3D12 vs Vulkan y and depth/viewport
   in backend or shader lowering, don't require Perro authored source forks.
6. Native validation and matched RGB captures on mixed standard/unlit, textured,
   animated, particles/shadows/UI and actual Perro scene. Diagnose mismatches
   before performance claims. Cold/warm build and GPU timestamps separately;
   compare same scene Rust Vulkan/Rust DX12/Hue Vulkan/Hue DX12 on RX7800XT.

## Native RHI offscreen provider milestone, Dec 29 17:14 PT
`std/src/render/native/rhi_d3d12.cpp` is an explicit experimental provider
behind the actual backend-neutral RHI ABI v7, not yet selected by a normal
Hue application or Perro build. Device/queue/fence, two command allocators,
offscreen RGBA8/RGBA16F, sampled D32 depth (typeless R32/D32/R32 views),
descriptor table bindless, generation-checked handles, default GPU-buffer
uploads, frame-local uploads, copied ordered range updates, RGBA8 sRGB
textures, sampler, indexed/instanced draws, pipeline formats/depth/blend/cull
and target readback. Force-bindful and HWND/surface are currently explicitly
unsupported; compute, mesh shaders, compressed/mips not advertised.
Persistent resource creations and destruction currently fence synchronously;
per-call frame staging allocation is correct but not yet optimized.
Direct DXIL shader backend_data only, no runtime compiler in provider.
D3D12 shader bytecode target coordinate/layout parity remains to implement.
Native D3D12 debug layer confirmed active; validation ERROR/CORRUPTION read
from ID3D12InfoQueue on teardown. Tests pass: six HDR presentation frames,
4096 exact pixels; six indexed/instanced textured mesh frames, expected
512 green pixels exact; sampled depth expected red values exact across
4096 pixels. Ordered updates, stale transient handle rejection, target
feedback rejection, invalid range, stale resource rejection exercised.
Source test tests/native/render_d3d12_resources_gpu.cpp takes four generated
DXIL filenames as arguments, optional --debug. Build with MSVC C11 core TU
(RHI_IMPLEMENTATION) and C++20 provider, d3d12.lib dxgi.lib dxguid.lib.
Candidate evidence PerroC/hue/renderer_parity_bench/d3d12-shader-candidate/provider.
Next: actual swapchain + per-frame timestamps, async resource retirement
and upload pages, remaining shader compiler artifact/ABI path, native mixed
Perro comparison.

## Native window + delayed GPU timestamp milestone (17:29 PT)
D3D12 provider now uses the real HWND and DXGI flip-discard chain (two
R8G8B8A8_UNORM buffers with sRGB RTVs), paired per-image depth, fence per
backbuffer and frame allocator, no forced sync for normal frames. Resizes
wait existing work then rebuild target views; minimized zero/hidden iconic
surface returns RHI_SKIP without consuming frame. Resource-only transfers
use internal recording and do not acquire/present the window. Draws submit
and present with tearing only when supported. Timestamp begin/end and
resolve use a per-frame query pair, read after existing frame fence;
resource-only transfers do not overwrite measured frame timestamps.
Native debug layer passed root offscreen resources, 512 exact colored mesh
pixels and 4096 exact sampled-depth pixels. HWND test: 12 native presents,
resize, minimized skip, restore, measured GPU query 18us on final available
small frame; no validation errors. Not a whole Perro performance claim.
Source tests/native/render_d3d12_swapchain_gpu.cpp takes vertex/fragment
DXIL files like the resource test. Link user32.lib in addition to D3D12/DXGI.
Compiler DXIL artifact and standard binding selection are still pending.


## RGBA8 mip-chain candidate

The chain extension now selects RGBA8 SRGB or UNORM typed textures with all
provided levels; the legacy single-level SRGB path uses the same upload.
Shared layout validation supports tightly packed odd-size and partial chains.
D3D12 places each subresource in one aligned upload allocation using queried
footprints, copies each level in one command list, transitions all levels and
retires the upload by its fence before publishing one matching SRV/handle.
Existing linear and nearest sampler modes already select linear and point
mip filtering; alpha stays linear, while SRGB RGB is decoded by the view.
BC1/BC3, force-bindful, compute and mesh remain outside this feature.
No RHI ABI or descriptor capacity change. The opt-in
`d3d12_rgba8_mip_chains_match_native_sampling_oracle` compiles the same checked
HueSL SampleLevel shader used by Metal to HDX and compares actual GPU
readback, including row gradients, fractional LOD, old single texture and
stale handle checks. Native D3D12 verification: 19 sampling/lifetime cases (4,864 pixels),
zero validation errors, original backend rejects first 3-level UNORM chain.

A second independently authored HueSL `textureSampleGrad` fixture uses explicit
fragment-local derivatives on an 8x8 full chain (known LOD0 through LOD3 and
LOD1.5), nonuniform base texels and out-of-range UVs to verify linear repeat
versus clamp. It emits both HDX and HSP with identical draw layout. The C
oracle can also be built with `HUE_TEST_VULKAN` and the Vulkan backend to
exercise actual SPIR-V in bindless or forced-fallback mode. Actual Windows
GPU verification passed nine cases (2,304 pixels each) on D3D12, Vulkan
bindless and Vulkan forced fallback. D3D12 debug validation reported zero
errors; Vulkan Khronos validation layer was unavailable, so no Vulkan
validation-layer claim. All four SPIR-V modules passed spirv-val Vulkan 1.3.

## Graphics queue completion and retirement

Ordinary accepted frames remain asynchronous. Frame and swap-image fences
are published only after Queue::Signal succeeds; failed attempts are never
used as completion values. A failed submission is terminal for that device.
A fresh accepted signal on the same queue can establish completion without
turning the failed operation into success. Shutdown makes one bounded
recovery attempt if required, and waits only for an accepted serial. An
unknown live-queue completion retains the affected Device and its GPU
resources until process teardown; confirmed device removal permits normal
release. The wait rechecks the actual fence and never interprets the
UINT64_MAX device-removal sentinel as completion. No runtime fallback to
another device is implied.

Frame-owned transfer references keep synchronous buffer creation staging
and destination, and target readback destination, alive through a failed
submission or wait. Texture chains already retain their staging/destination
in frame-owned storage. Allocator reset, upload-page and descriptor reuse,
resize, and delayed destruction require an accepted completed fence; a
terminal failed device refuses new work and retirement against stale
serials. Healthy frames incur no extra queue submission, wait, or allocation.
