# Persistent indexed and instanced drawing

Renderers can keep vertex and index geometry on the GPU across frames. Existing
HueSL storage-buffer vertex access works with the native Vulkan indexed vertex
builtin; no CPU-side triangle expansion or shader-side index lookup is required.

    let indices: [u32; 6] = [0, 1, 2, 0, 2, 3];
    let mut index_buffer: render::Buffer = 0;
    status = render::create_index_buffer@(device, &indices, &mut index_buffer);
    // Once per frame, after setting the pipeline and push data:
    status = render::draw_indexed(device, index_buffer, 6, 0, 0, 1, 0);

The arguments are index count, first index, signed base vertex, instance count,
and first instance. The RHI counts actual draws and instanced triangle counts.
Destroy the persistent buffer outside frames. Ordinary buffers and frame uploads
are Vulkan index-capable as well; frame upload handles expire with their frame.
The backend validates the index-byte range and live generation without scanning
index values on the CPU. The shader's vertex range and adjusted index values
remain the caller's contract, just as they do for low-level nonindexed draw.
Mesh-shader pipelines reject indexed draws. The optional v4 RHI extension
preserves v1/v2/v3 providers; providers that do not implement indexed drawing
return unsupported. Vulkan bindless and forced fallback both use the same
native vkCmdBindIndexBuffer/vkCmdDrawIndexed path.

## Native validation (Windows, Dec 29)

- Strict C11 / Wall / Wextra / Werror compilation of bridge and backend passed.
- Native GLFW target regression tested nonindexed and indexed instanced paths
  in bindless (mode 1) and forced fallback (mode 0). Exact full readback hash
  0f80fda1ecd27e79 in all four runs; row padding intact. Verified first index
  1, signed base vertex -1, two instances and first instance 3; stale handle,
  invalid handle, excessive extent, zero instances, drawing outside a pass,
  target feedback and resource lifetime all rejected. Draw counts 3, triangles
  6/12 respectively. No Vulkan validation errors; preexisting calibration
  function lookup warning observed.
- Standalone Hue quad using create_index_buffer/draw_indexed compiled and ran
  five actual frames in release for both C and Cranelift, both binding modes.
  Used shader-capable hue-features.exe and copied live std; MSYS2 runtime
  path required for the optional validation layer. This is functional native
  interoperability, not a performance result and not a claim of Rust renderer
  parity. Benchmark repeated geometry and genuine Perro camera/material/scene
  workloads next. Perro-specific state, lights and materials stay in PerroC.

### Optional compacted indexed draw (ABI v11)

The dispatcher defines an optional sealed stable-compaction capability. Old
v1–v10 providers, missing or incomplete v11 tables, and unsupported devices
return `RHI_ERROR_UNSUPPORTED`. Vulkan v11 implements the optional table when
actual device/queue limits permit the sealed kernels. The D3D12 v11
bindless provider uses the sealed DXIL equivalent. Other stock providers
remain unsupported. There is no implicit CPU fallback.

* `compute::compaction_limits` reports device capacity and plan count.
* `render::prepare_compacted_draw@` fixes a persistent mesh index range and
  capacity (1–65,536). The returned existing `Pipeline` handle is a distinct
  plan, not a graphics or resident-compute pipeline. Release it between frames
  with `render::destroy_compacted_draw`.
* `compute::compact_indices` records once per active frame, outside a pass.
  The resident mask contains u32 flags, nonzero means visible. The independent
  writable resident output receives ascending original indices. Count zero
  is legal and must reset the provider-owned private indirect argument.
* `render::draw_indexed_compacted` submits at most one indexed indirect draw
  inside the active graphics pass using the same plan and its current output.
  The explicit four-byte-aligned byte offset identifies a reflected Buffer
  handle in the current draw data. Providers must check exact live handles,
  same-device resource ownership to the extent supported by the existing
  handle contract, roles, capacities, range, and current unchanged output
  provenance. Later writes to the output invalidate the plan for that frame.

Callers cannot pass a shader artifact or write the indirect command. Providers
own trusted sealed kernels, scratch, command arguments, barriers and actual
GPU retirement. Raster shader semantics and adjusted vertex indices retain
the existing indexed draw trust boundary. The CPU draw statistic increments
once per accepted indirect submission; the GPU-only instance count is not
read back, so the triangle statistic excludes compacted draws. No subsequent
provider support or GPU execution is implied by the ABI itself.

#### Vulkan sealed implementation

The three SPIR-V modules are provider-owned, reproduced by
`tools/embed_indexed_compaction.py` from the exact reviewed compiler HCP1
packet. The script rejects a different digest, ABI or stage bytes. No runtime
shader compilation, public writable indirect argument, or arbitrary shader
trust is introduced. Each prepared plan owns two frame slots of private
count/offset storage (256 u32 each) and one five-word indirect command per
slot. Only preparation allocates the three pipelines, descriptor sets and
scratch; dispatch records on the current graphics/compute queue and uses
buffer dependencies between stages and before indirect/graphics reads.
The mandatory scan always overwrites all command words (including zero
instance count), even when candidate count is zero. Nonzero flags produce
stable increasing IDs, and only the initialized prefix is drawn.

Plan, resident mask and output IDs have per-module issued generation IDs.
Existing ordinary persistent index buffers retain the existing local raw
handle contract: their numeric IDs are not unique across devices, and
callers must supply the originating device. The plan fixes its index range,
revalidates the live local handle before compaction and draw, and rejects
transient and resident writable index buffers. The raster shader still
owns adjusted vertex indexing and its interpretation of the reflected
output Buffer. A current frame token requires that exact live output in
the active reflected Buffer field; CPU buffer updates, other compactions
and resident shader writes invalidate it. Destroyed plans retain native
resources through the existing actual frame-fence retirement protocol.
Unknown queue completion follows the existing terminal quarantine path.

No host map, wait, submit or dynamic descriptor allocation is needed
inside compaction. Ordinary raster fallback descriptor caching still has
its existing first-use allocation behavior. No indirect-count array,
arbitrary command writing or general user scatter/atomics capability is
introduced. Native tests are required to establish executable support;
this API does not by itself establish an application speedup.

#### D3D12 sealed implementation

The equivalent provider-owned DXIL stages are generated from the pinned
D3D12 HCP1 using the same embedding tool with `--backend d3d12`.
The existing shader-visible descriptor heap retains every graphics and
resident slot at its original offset. Only an appended 128-descriptor
range (8 plans × 2 frame slots × 8 stage bindings) is reserved. Each plan
owns its private DEFAULT UAV scratch, three precompiled stages and one
indexed draw command signature. Preparation creates these objects but
submits no upload or initialization work; the mandatory scan writes all
five private command arguments before indirect use. The exact DXIL
b0 parameter layout is 20 logical bytes; two root-constant register
vectors are supplied with the unused three words zero. Stage root tables
match the sealed raw SRV/UAV registers.

Count and offsets transition UAV to GENERIC_READ between stages; args
transition UAV to INDIRECT_ARGUMENT, visible IDs to GENERIC_READ before
raster consumption. One ExecuteIndirect command (no count buffer or
caller-authored argument) consumes the private 20-byte draw record.
The same plan/resource/frame provenance checks and CPU-known statistics
rules apply. Accepted queue fences alone retire resources; if completion
is unproved the existing terminal device quarantine retains the entire
native ownership graph. Existing D3D12 bindful-forced mode remains
unsupported; no fallback or application speedup is implied.
