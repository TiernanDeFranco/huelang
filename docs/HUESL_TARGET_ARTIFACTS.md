# Target-native HueSL artifacts (roadmap)

## Verified now

Graphics .huesl imports are compiled before ordinary Hue type checking. The
compiler validates, specializes constants, lowers draw resources, generates
default bindless and fallback SPIR-V variants (or native target artifacts),
embeds them in a Hue Program, and
generates strongly typed Draw plus pack. No game-time source compilation or
shader source files are required. hue shader exports the same validated
graphics bundle or compute SPIR-V for development and compatible hot reload.
The Metal target emits native offline metallib for supported graphics and portable maps.

D3D12 graphics now have an explicit checked offline path using installed DXC:

```powershell
hue shader mesh.huesl --backend d3d12 --dxc C:/path/to/dxc.exe --out mesh.hdx
hue shader mesh.huesl --backend d3d12 --dxc C:/path/to/dxc.exe --out mesh_native.hue
```

The `.hdx` artifact contains native SM6.0 vertex/fragment bytecode and layout
reflection. The `.hue` export exposes the same bytecode as `[u32; N]` functions
`vertex_dxil()` / `fragment_dxil()`, a `Program`, `layout_id()`, `bindings()` and
the canonical typed `Draw` / `pack` interface. It can be imported like any other
Hue module. No SPIR-V or HLSL shader compiler is shipped. Both exports validate
the exact DXIL containers; malformed shader source leaves a prior export intact.
The current desktop D3D12 descriptor-table ABI is 4096 buffers, 4096 textures,
2048 samplers. The fixed portable u32 map has an offline D3D12 compiler
path (HDC1), separate from the HDX1 graphics bundle. The D3D12 provider
implements the fixed synchronous map using private prepared resources.
A non-bindless D3D12 graphics variant, general GPU-resident compute and mesh
shaders remain distinct and are not implemented by this fixed-map provider. Direct `.huesl` imports also support selecting the GPU backend
independently of CPU code generation:

```powershell
hue build main.hue --shader-backend d3d12 --dxc C:/path/to/dxc.exe
```

`use pkg::shaders::mesh;` now yields the DXIL typed interface directly without
writing a generated `.hue` file into the package. Vulkan remains the default.
An explicit SDK compiler and, on Windows, both adjacent DXC DLLs are required.
For the existing straight-line portable u32 compute map, `--out map.hdx` emits
HDC1: magic, DXIL byte length, workgroup width, fixed-map ABI 1, reserved zero,
then validated offline `cs_6_0` DXBC/DXIL words. The `--out map.hue` and direct
import forms expose the same packet through the historical `compute_spirv()`
word array, workgroup size and generated scalar CPU implementation. The exact
native roles are bounded raw input SRV t0, output UAV u0, and count constant b0;
the checked scalar IR can let DXC eliminate an unused input. There is no
arbitrary writable bindless resource, storage texture or runtime HLSL path.
The compiler checks the actual DXIL compute kind, PSV0 group width and
resource coordinates before publishing. A malformed or unsupported artifact
does not replace an existing export. These checks establish compatibility
metadata, not the semantic safety of arbitrary hand-authored shader bytecode;
the native map packet remains a trusted compiler-generated input, just like
the existing GPU shader artifact boundary.

D3D12 uses private persistently mapped upload/readback storage, a bounded
default-heap UAV, two raw heap descriptors and a count root constant. No
graphics descriptor, frame allocation or presentation state is reused.
Dispatch remains idle-only and synchronous on the existing graphics queue;
a UAV-to-copy transition orders output before readback. Only an accepted
fence completion permits output publication. If submission fails, any live
unproved work is not reused or freed: a bounded fresh fence recovery is
attempted, and an unrecoverable live queue retains its failed device until
process termination, disables further D3D compute preparation and logs why.
Ordinary successful dispatch/disposal does not leak or allocate new buffers.
This is not a writable bindless or arbitrary GPU-resident dispatch API.
The in-process and compressed shared disk shader caches key the full composed source, backend/resource ABI,
and tool identity. A changed transitive import or tool changes the bytecode;
invalid source or missing tool fails instead of returning a cached shader.
Perro now uses direct imports by default on D3D12; its two derived shader sources are prepared by the existing variant stage. `target_shader_backend("d3d12")` selects backend-specific scoped imports at compile time.

On the Windows test host, checking four actual Perro mesh/particle/present/shadow imports
with a new cache took 10.17 s wall time (6.16 s load); three fresh-process warm
checks averaged 1.31 s (~34 ms load on first warm run). This is a cold/warm
whole-check comparison, not a runtime speed claim. Four shader artifacts occupied
87,549 bytes compressed versus 129,267 decoded, and passed cache audit.

## Target-specific compilation contract

Select a shader backend from the build target (not the CPU codegen backend).
A Hue Cranelift or C executable may use the same Vulkan artifact. Optional
multi-backend shipping builds embed a named artifact for each chosen backend.
The loader selects compatible precompiled data; it must never silently compile
HueSL from source if an artifact or licensed SDK toolchain is missing.

* Vulkan: current validated SPIR-V. Build bindless and fallback variants.
* D3D12: lower to HLSL, then compile shader stages offline with DXC to DXIL,
  using appropriate shader model and resource layout. Preserve an explicit
  fallback resource-binding variant for devices without descriptor indexing.
* Metal: `hue shader path.huesl --backend metal --out path.metallib` uses
  the Apple macOS SDK to compile validated vertex/fragment HueSL through
  MSL and AIR into a native Metal library. The initial graphics artifact
  supports inline draw values in buffer 29 and direct read-only storage,
  sampled 2D texture and sampler slots. Reflection includes canonical draw
  size, stage entry names, resource kind/slot, required minimum buffer bytes,
  and the runtime-sized buffer byte-length table in slot 30, in reflected
  order. Native binding must reject a range smaller than its minimum size;
  valid nonempty ranges return zero for an out-of-range shader index.
  `--backend metal-bindless` emits a separate Tier 2 texture/sampler and
  guarded read-only storage native artifact with the same draw layout and reflection as direct. Supply
  both artifacts to the Metal RHI; the runtime chooses the native variant only
  on macOS 13+ devices reporting Tier 2 and when not forced to fallback. The
  native tables use the canonical 512/256/128 buffer/texture/sampler slots and
  512 byte lengths. The backend uses independent typed resource pools: 256
  persistent + 256 transient buffer slots; 256 textures; 128 native samplers
  (256 in direct mode). Pipeline, target and compute pools are separate.
  The backend fills its per-frame heap in GPU-retired mapped storage, updates
  fresh upload slots before submission, validates all referenced generation
  handles and resource types, and retains indirect resources through command
  completion. This is resource-table indexing, not a claim of lower CPU time.
  Naga 30.0.2's MSL ReadZeroSkipWrite runtime-array guard originally emitted
  `uint(i) < 512 && _buffer_sizes.size0[unsigned(i)] != 0u ... _huesl_buffers[_e6].inner->items[i]`
  where `i` is the element index while `_e6` is the descriptor handle.
  The result can select the wrong length and miss the element boundary.
  Hue now recognizes only the canonical generated storage chain and lowers
  each indexed read to a typed value-returning WGSL helper. The helper checks
  descriptor <512, then element <arrayLength for that exact descriptor,
  returning the element type's zero value before any load on refusal.
  Array length queries use the same descriptor guard. Generated helper calls
  evaluate an index once, including nested buffer reads; signed negatives
  convert to a large unsigned index and return zero. Naga validates the new
  module, and an independent typed IR gate verifies the sole storage global
  is the canonical read-only heap and no storage references exist outside
  generated helpers or escape through a storage pointer parameter. Only then
  does the MSL backend use its correct Restrict bounds path as a redundant
  clamp for storage; there is no unchecked writer policy and no generated
  MSL search/replace. The runtime still checks every reflected generation,
  type and minimum binding size before encoding any draw. Noncanonical
  accesses and pointer escapes are explicitly rejected in native artifact
  mode and remain direct in automatic imports. The shader cache key includes
  the guarded-storage ABI so older direct-only results are not reused.
  Mesh remains a separate gate. Graphics and portable compute imports are
  supported through the Metal build target described below.
  The Apple Silicon GPU tests
  compare exact direct and actual native texture+buffer draws and out-of-range
  reads, and assert a failed compile preserves the valid library.
  Additional native M1 shape oracles check scalar u32, padded vec3f, fixed
  array<vec4f,2> and mat4x4f elements at exact 4/16/32/64-byte strides.
  Both compiler-generated native and direct libraries render 32,768 exact
  RGBA8 pixels across eight executions. A two-element persistent range at
  slot 0 and a one-element transient range at slot 511 include deliberate
  trailing partial elements. The transient is allocated after the native
  heap is already used. Length reports, signed negative and one-past
  reads, nested bounds, stale handles and undersized ranges are checked.
  This expands proof coverage, not storage write or heterogeneous buffer
  support; those remain outside the shared draw-resource contract.
  On unified-memory Metal devices, the native renderer's frame allocator uses
  reusable mapped `MTLStorageModeShared` buffers. A producer writes directly
  into aligned spans of the actual GPU buffer; no staging allocation or copy.
  A slot cannot be reused until its command buffer completes. The native test
  holds all three slots in flight, verifies a fourth request skips instead of
  overwriting, then checks the reused address and 16,384 exact rendered pixels.
  The experimental offscreen Metal RHI uses this allocator for frame uploads.
  A caller-supplied byte span incurs one memcpy into the mapped GPU buffer;
  direct writable spans remain an internal allocator API. Non-unified devices must use
  their own upload path; shared memory is not a blanket optimization for static
  textures or GPU-only attachments.
* External targets: explicit authorized vendor shader toolchain, SDK identity,
  artifact type and entry/stage/target settings. Fail with a clear actionable
  diagnostic when the requested compiler or SDK is unavailable. Don't infer
  private console APIs or claim native support without licensed access/testing.

Generated host-facing Draw should retain canonical logical types and fields;
backend pack may choose a different byte layout/descriptor binding map when
necessary. Record stage, target, entry point, artifact version, binding
reflection, layout ID and required features. Shader cache keys must include
composed import graph, target/backend, variant, shader features, compiler and
SDK binary/toolchain identity, layout ABI and compiler flags. Atomic artifact
publishing and reload compatibility checks remain mandatory. Debug sources
and reflection may be useful but stripped shipping artifacts need only
bytecode and required resource metadata.

Acceptance: compile independent minimal shaders, then actual translated Perro
unlit/PBR/shadow/UI/compute passes; compare native color/depth output in matching
scenes, test malformed or unsupported targets, stale cache, source-free
relocation and shader import removal/dead code elimination. Compare CPU preparation,
GPU timestamp, resource uploads and draw calls across real matched workloads.
Vulkan and D3D12 graphics have native Windows verification. Metal now has a
bounded native offscreen and Cocoa-window RHI provider on Apple unified-memory hardware:
`rhi_metal_backend()` drives the generic dispatcher with offline `MTLB`
artifacts, exact entry points, merged direct bindings and required buffer
minimum sizes/size slots. The host adapter in `rhi_metal.h` is a trusted
metadata boundary; it does not infer ABI from arbitrary metallib bytes.
The native RHI test renders four 64Ã—64 frames each for a plain and textured
triangle (32,768 exact pixels total), including per-frame ring uploads,
stale and undersized buffer rejection and dynamic out-of-range shader reads.
It also rejects invalid attachment format IDs and lifetimes. RGBA8 offscreen target readback waits for its exact producing command
buffer. A versioned `rhi_metal_surface_t` may supply the native Cocoa NSWindow
from Hue's window API as backend user data. The provider owns a CAMetalLayer,
uses native backing-pixel sizes, preserves the offscreen RGBA and window BGRA
pipeline variants, submits/presents the acquired drawable, and skips hidden,
minimized or unavailable surfaces. The native window test confirms actual
positive presentation timestamps and exact BGRA pixels at 128Ã—96 and 176Ã—104
(48,896 pixels across three presented captures), plus a framebuffer-only
96Ã—80 recreation, hide/show, close and layer teardown. Optional native
pre-present hooks permit an explicit diagnostic blit; default presentation
does not copy the drawable. Offscreen passes use the same generic API and
remain RGBA8 even on a window device. Window devices have main-thread
ownership; an unavailable drawable skips the whole frame. Other Cocoa DPI
configurations and live minimize transitions were not separately exercised.
On the M1, the actual device reports Tier 2. Native compiler-generated
texture/sampler variants render 28,672 exact pixels in each native and forced
direct mode, including three submissions before readback and resource
destruction before collecting results. Both the reviewed handwritten ABI witness and the actual compiler-generated
storage/texture/sampler artifact render 16,384 base pixels and 20,480 ordered-
update pixels per mode, including stale/short/wrong-kind handles, same-frame
storage writes and GPU retirement. A separate structured-record native witness
renders 5,376 exact pixels per mode with actual high/low descriptor slots,
distinct buffer lengths, signed and unsigned out-of-range indices, nested
member/record reads, descriptor swaps, and a same-slot resource generation
change before collecting previous GPU work. Invalid indices return zero,
not another buffer or element. No measured performance advantage is claimed.
High-level Hue graphics imports are available through
`hue build examples/render_metal_triangle --backend c` on ordinary hosted
Apple arm64; the CLI now defaults to Metal for this actual native host.
`--shader-backend metal` remains an equivalent explicit choice, and explicit
Vulkan/D3D12 requests are not silently changed. External/cross, non-native
source ABI overrides, APE and freestanding/firmware targets retain the portable Vulkan default; the
standalone `hue shader` command keeps its original default. No GPU is probed
at compile time. The native Metal renderer still rejects incompatible SPIR-V
packets rather than compiling source at runtime. The offscreen HDR/depth
example verifies a no-GPU-flag native build and explicit Vulkan rejection;
separate backend packet and projection cache tests cover defaultâ†’Vulkanâ†’default.
The same generated Program/Draw/pack API carries versioned native stage packets
with entry names, buffer minima and size-slot reflection. Direct MTLB libraries
are always compiled offline; texture/sampler and guarded storage native Tier 2
variants are selected when supported, with direct fallback for unsupported storage
shapes, unsupported devices or forced direct selection.
The build cache includes the Apple tool binaries and SDK identity. The native
Metal factory in `std::render::metal` links statically and uses the same
`std::render`, `std::render::target` and `std::window` operations as the other
providers. The example verifies 64 aggregate exact RGBA pixels for two shaders
with automatic and forced fallback selection, and checks an actual positive
drawable presentation timestamp from the window path. Presentation diagnostics
are opt-in; they do not enable Apple's Metal API validation layer.

For a window renderer, `#render::open[window,force,validation,&mut status]`
expands to the existing trusted native factory that matches the selected
shader-artifact backend and hosted OS: Metal on macOS, Vulkan or D3D12 on
Windows. It is a compile-time dispatch, not GPU probing or a new runtime
function. Zero force requests the backend's automatic descriptor path;
Vulkan and Metal permit forced fallback while D3D12 explicitly returns
`unsupported()` if a nonzero force is requested. The caller owns the
returned non-null device and must shut it down before closing the window.
`#render::open_offscreen[force,validation,&mut status]` is currently available
for Metal only. Mismatched and unavailable OS/artifact pairs are rejected
during checking; explicit backend-specific factories remain available.
This does not install SDKs or link the Windows D3D12 DLL automatically.
Metal's native table capability and shared-memory choices remain determined
by the actual device and per-pipeline artifact compatibility.

Metal now supports generic indexed/instanced draws from persistent or GPU-retired
transient u32 buffers, checked index ranges and generation handles, D32 depth
attachments for color targets and Cocoa drawables, and independent depth test/write,
winding/cull and straight/premultiplied blending. Depth is cleared to 1.0; sampled
depth is target-owned and preserved for later passes. The high-level
`examples/render_metal_indexed` verifies exact composited RGBA and sampled depth
pixels, including first-index/base-vertex/first-instance offsets, back/front
culling, occlusion, disabled depth writes, and stale/invalid/feedback rejection
in both automatic and forced-direct modes. The native Cocoa window regression
also draws indexed from a transient offset and checks equal-depth rejection
through resize/recreation. No cross-backend timing claim is made. Metal
additive blending now follows the existing public straight-source contract:
source RGB times source alpha plus destination RGB, with additive alpha.
On normalized attachments the accumulated result clamps. The native
Apple M1 oracle verifies 4,096 RGBA8 and 3,072 RGBA16_FLOAT exact pixels in
each of native argument-table and forced-direct modes, including a zero-alpha
nonzero-color layer, successive fractional-alpha layers, normalized saturation,
and linear HDR RGB above 1.0. The ordinary Hue API fixture also passes fresh,
warm and source-free native execution. Vulkan already implements that
contract. D3D12 now uses SRC_ALPHA for additive source RGB (the same
straight-source contract), with destination RGB and both alpha channels
additive. The Windows headless native oracle uses the same HueSL source
compiled to HDX1 by installed DXC; 4,096 exact RGBA8 and 3,072 exact linear
RGBA16_FLOAT pixels match the expected results for zero and partial alpha,
accumulation and saturation. Three existing blend modes retain 3,072 exact
control pixels. This establishes the D3D12 additive contract, not complete
renderer parity across every backend or an actual Perro scene.

Metal implements the existing `std::render::create_texture_chain` contract.
RGBA8_UNORM retains numeric channels (e.g. ambient occlusion and normal maps),
while RGBA8_SRGB decodes RGB only; both accept explicitly supplied mip levels,
including legal partial mip chains. The shared layout checks exact byte count,
dimensions and level count before allocating any texture. Mip sampling uses
the same nearest/linear filter choice as the Vulkan provider. BC1 and BC3
sRGB compressed chains are available only when the native device advertises
BC compression; sub-block mips and non-power-of-two edge blocks use rounded
block pitches. No automatic mip generation or CPU decompression is introduced.
The Apple M1 native and forced-direct fixture tests 4,864 sampled pixels each,
exact except for a one-byte tolerance on sRGB decode and half-level interpolation.
It checks level selection and clamping, partial chains, distinct edge blocks,
BC1 RGB and BC3 alpha, truncated/oversized/invalid-count chains, idle-only
creation, and retirement before collecting submitted pixels. Ordinary Hue
code also creates and samples a linear two-level texture in both modes through
fresh and warm builds. Other Metal devices were not tested; D3D12 currently
only implements one-level RGBA8_UNORM via the chain API.

Metal transient frame uploads retain the existing 1 MiB shared primary
allocation. When that page is full, a larger transient upload or the native
argument-table packet may use shared spill pages owned by the same GPU-retired
slot. The provider keeps at most 16 MiB total retained upload storage and
16 spill pages per frame slot (up to three in flight). A changed workload may
reclaim only unused pages in the retired slot, after the replacement allocation
succeeds; during replacement one extra candidate page temporarily exists.
The exposed upload capacity remains the primary page size; no new public API or
unbounded memory growth is introduced. The fixed ring allocation and existing
persistent buffer-update path retain their contracts. A GPU-gated fixture
validates 16,384 new spill-backed pixels, reuse after completion, distinct
in-flight addresses, injected allocation failure without losing old pages,
and exact budget/alignment refusal. A separate general RHI fixture renders
24,576 exact pixels in native argument-table and forced-direct modes: uploads
saturate the primary page, reference the final element of a >1 MiB storage
buffer, and add a fresh transient after the heap's first use. Stale/oversized
handles remain refused. This proves capacity and lifetime, not a speedup.

Persistent buffer writes use the existing ordered `render::update_buffer`
contract. On the unified-memory provider, a shared MTLBuffer whose last
encoded use is absent or complete is written directly by one memcpy, without
staging allocation, a GPU blit, or an explicit CPU wait. A shader read or
index read marks the actual consuming command buffer. If an earlier draw or
copy still depends on those bytes, the new data instead goes into a mapped
retired frame-ring span and a GPU blit is encoded in command order. Larger
ordered writes that cannot fit the primary span reuse the same bounded
16 MiB GPU-retired spill pool as transient uploads. Over-budget requests
or spill allocation OOM retain the exact-size dedicated shared source
fallback. The GPU copy is still necessary to preserve earlier consumers;
only the source allocation is reused. The test verifies old/new colors in four
ordered draws, input mutation after return, a large overflow upload, index
writes that would otherwise retroactively alter earlier geometry, and resource
retirement and direct writes after completed readback. A Cocoa native test
uses a real Metal shared-event gate to hold an earlier submission in flight
and confirms the next frame orders its index update rather than writing the
live shared bytes directly (512 exact before/after pixels). Both the ordinary Hue
program and native table witness exercise the generic update API. Invalid
ranges, transient/stale handles and updates outside a frame are rejected.

For a matched M1 workload of 12 frames (three event-gated concurrent slots)
and four draws per frame, both actual native argument tables and forced
direct mode rendered 12,288 exact RGBA pixels each, including two distinct
small writes into nonzero reusable spill offsets and caller-input mutation.
The previous path requested 44 dedicated source allocations per mode; the
new path requested six retained spill pages and no dedicated source
allocations, with no new pages after the first batch. Direct CPU writes and
ordered GPU copy byte totals were unchanged (64 and 12,583,616 bytes
respectively). Another 1,792 pixels per mode exercise the over-budget
fallback, a fault-injected spill OOM, and failure of both allocation routes
without altering earlier bytes or counters, followed by successful recovery.
This allocation-count result is not an end-to-end frame-rate claim.

Metal `render::stats().gpu_ns` now reports the latest successfully completed
command buffer's actual GPUStartTime-to-GPUEndTime interval in nanoseconds.
The ring samples without waiting, caches the most recent valid completed
interval when recycling a slot, and excludes canceled, unsubmitted or
errored work. Its GPU interval can include ordered copies and other work in
the command buffer; it is not directly comparable to another backend's
timestamp scope. No performance improvement is claimed without a matched
comparison.

Metal handle issuance retains the existing 32-bit layout (lower 12 bits
are the shader-visible slot for buffers, textures and samplers). Its 20-bit
generation advances globally *per numeric index*, not once for every resource
in the process. Overlapping per-kind shader indices share the same generation
counter. The final generation is issued once and only that index retires
thereafter. Neither another device, another kind, nor a stale handle can alias
a newly created resource. Transient uploads rotate through their independent
buffer range, keeping persistent first-fit placement. An unpublished atomic
reservation is rolled back on upload or multi-attachment target failure
without consuming a generation or changing the cursor. No additional GPU
wait, descriptor-table entries, or shader packet changes are required.

The existing offline Metal artifact already defines independent tables of
512 buffers, 256 textures and 128 native samplers. The former native backend
incorrectly made all resources compete for one 256-row pool; an interleaved
mixed load stopped after 84 buffers, 84 textures, 83 samplers and five
opaque pipeline/target handles. Now the full existing tables are independent:
256 persistent buffers, 256 transient uploads per frame, 256 sampled textures
(including target-owned textures), 128 native samplers or 256 direct samplers,
and 256 each of pipelines, targets and prepared compute kernels. Opaque kinds
use disjoint handle indices outside the shader descriptor tables. Residency
and retained GPU objects are keyed by their validated typed row, not the
overlapping numerical shader index. A live bitmap visits only occupied shader
rows when constructing a frame's immutable tables and reports persistent
resource counts without a GPU wait. The host state is bounded at 633,440
bytes per device on Apple arm64 (1,792 fixed 352-byte rows and small masks/
state), versus 91,008 bytes previously. This does not enlarge GPU tables.

Native and forced-direct mixed-capacity fixtures fill each shader pool,
submit maximum transient slots, still create opaque targets, and exercise
the highest legal shader indices and forged one-past-end indices. They
render 1,280 exact RGBA pixels each, including overlapped low indices,
cross-device/wrong-kind/stale refusal, GPU-gated destruction and same-slot
recreation, ordered updates and destroyed target-child texture rejection.
Capability limits are maxima subject to real allocation and generation
availability; they do not guarantee physical memory.

On M1 the previous implementation refused allocation after exactly
1,048,568 transient uploads plus six persistent resources. The native
offscreen replacement issued 1,100,000 distinct handles across 5,500
submitted frames on two devices (initial shared-pool test: 253 usable
transient slots each; independent pools: 256 each), rejected
stale and foreign indices, and rendered 4,096 exact indexed RGBA pixels
after the old ceiling. An isolated boundary fixture also exercises the final
representable generation, concurrent buffer creation, exhausted-slot skip,
and rollback on real native target allocation failure and capacity refusal.
The finite slot generation space remains intentional: exhaustion is refused
rather than allowing ABA reuse. This is an availability/correctness fix, not
a measured game frame-rate improvement.

Offscreen color targets now implement all three existing generic attachment
formats: linear RGBA8 UNORM, RGBA8 sRGB, and linear RGBA16 FLOAT. The latter
uses native MTLTexture RGBA16Float, not an 8-bit emulation. Target-specific
pipelines compile against the exact attachment format, and a mismatched bind
returns invalid state without replacing an earlier correct binding. The
ordinary offscreen device default remains linear RGBA8 UNORM. Cocoa window
devices now select a BGRA8 sRGB CAMetalLayer with sRGB color space. Their
default pipeline uses RGBA8 sRGB offscreen and a corresponding BGRA sRGB
window variant; explicitly requested RGBA8 UNORM and HDR pipelines are
offscreen-only.
Readback uses four bytes/pixel for 8-bit targets and eight bytes/pixel for
native-endian binary16, validates pitch and size, and preserves row padding.

The high-level `examples/render_metal_hdr` uses the ordinary target/raster API
to draw a depth-occluded HDR scene, blend transparently without modifying stored
depth, then tone-map the sampled HDR texture into both linear and sRGB 8-bit
targets in one GPU submission. Both automatic Tier 2 and forced-direct modes
produce exact binary16 (2.0,1.25,0.625,0.75) across 16 pixels each, linear
tone-map RGBA (170,142,98,191) and sRGB (213,197,167,191) within one byte, with
depth still 0.25. Invalid format binds, invalid pitches and target-owned texture
destruction are rejected. A window device also renders a separate offscreen
HDR target with 256 exact binary16 pixels and refuses an HDR bind in a
BGRA8 drawable pass. These checks cover linear HDR render and post-processing;
they do not claim macOS EDR/HDR display output. The revised sRGB window
fixture checks encoded BGRA bytes and real presentation but still requires a
separate visible-window native run. The new offscreen canvas sRGB fixture
verifies automatic Tier 2, forced direct and direct-only stages in dev and
release: 12,288 actual pixels across sRGB encoding, alpha blending and
sampling into a linear UNORM target, within one byte. Invalid target-format
creation and mismatched pipeline use are refused. Previous UNORM canvas
outputs remain exact.

The existing portable `@compute @workgroup_size(1..256)` u32 map now also
lowers its validated scalar IR to MSL and an offline MTLB using the installed
Apple SDK. Imports with `--shader-backend metal` supply an HMC1 native stage
packet through the historical generated `compute_spirv()` word-array
function; `std::render::compute::prepare`, `#compute::run` and `dispose`
are unchanged. The exact packet includes library bytes, entry, width and
version magic. The native fixed direct ABI uses input/output storage buffers
0/1, immediate invocation count 29, and logical byte lengths 30. Compiler-
generated storage binding arrays are **not** used, even on a Tier 2 device.
The CPU fallback remains generated from the same checked scalar map.

A prepared GPU kernel owns two reusable shared Metal buffers, supports partial
workgroups and zero-length no-op dispatches, copies input before dispatch,
and copies output only after successful completion. Dispatch is idle-only and
synchronous on the same command queue as render/ordered buffer updates. The
portable bounds are 1..256 threads per group, 65,535 groups, up to 16 Mi
elements subject to those group and actual device buffer/pipeline limits;
invalid or stale handles and malformed packets are rejected. Unsupported valid
capacity can use the existing forced/unsupported CPU fallback. General
storage-image compute, arbitrary compute I/O, asynchronous dispatch, compute
timestamps and mesh shaders are outside this contract.

The high-level `examples/render_metal_compute` runs real GPU maps with 257
elements (including u32 wraparound), checks every value against the generated
CPU implementation, and uses a GPU result as an actual index buffer. It
submits graphics and an ordered index update, then synchronously computes
before reading both exact rendered targets. The test deletes its private
shader source and cache and runs the built executable without PATH tool
discovery. A native width-7 fixture checks repeated, partial and full maps,
zero/oversized lengths, invalid and stale packets/handles, aliasing, and
unchanged output on refusal. A real shared-event-gated Cocoa regression
verifies synchronous compute completes only after the earlier queued graphics
and update. The GPU does not invoke a source compiler; only offline-produced
library data is loaded. Graphics GPU timing remains separate from compute.

Storage pointer escapes, additive blending, general compute, mesh and
discrete-memory support are not implemented by this provider. This is not yet a complete Perro renderer port.
Console SDK backends remain unimplemented.

### Prewarmed Metal pipeline replacement

The ordinary `std::render::replace_pipeline` takes an already prepared native
pipeline between frames. Metal validates device, kind and generation before
retiring the old handle; previously submitted Metal command buffers retain
its native pipeline state until completion. There is no added GPU wait or
runtime shader compile. Missing, stale, foreign-device or wrong-kind handles
leave the current pipeline unchanged, and replacement during a frame is
refused. The old logical handle becomes invalid immediately on success.

SPIR-V `.hsp` file reload remains explicitly unsupported on Metal (including
before attempting file access), rather than confusing a native artifact with
a Vulkan packet. RHI extension ABI v8 separates SPIR-V file-reload capability
from prewarmed pipeline liveness. Version 2â€“7 tables retain their original
behavior and are never read beyond their declared layout; v1 has no extension.

Native M1 oracle gates an actual in-flight frame, replaces the pipeline before
the GPU can finish, and checks 8,192 exact old/new RGBA8 pixels in each of
native argument-buffer and direct modes. A guard-page fixture checks legacy
ABI 1â€“7 and v8 capability behavior, including unknown-version refusal. An
ordinary Hue source-free C application exercises the same public replacement
API with compiler-generated Metal artifacts. This is a Metal implementation,
not a Windows-native or file-reload parity claim.

### D3D12 generated descriptor names

HLSL backend identifier spelling is not the HueSL source identifier. Numeric
suffixes, trailing underscores, case-insensitive HLSL keywords, and collisions
may all trigger a Naga-generated name change. D3D12 descriptor-table lowering
matches the exact generated declaration shape and validated typed resource
kind/group/slot, then uses the backend's emitted identifier. A missing,
duplicate, malformed, or conflicting binding is rejected rather than guessed.
The reflected layout/slot ABI is unchanged; Vulkan and Metal lowering are
unaffected.

### Opt-in entry-reachable draw reflection (offline artifacts)

`hue shader shader.huesl --reachable-draw --out bake.hsp` compiles the
existing vertex/fragment entry pair and reflects only its reachable draw
resources and value members. The same option applies to offline D3D12
(HDX or generated Hue module) and Metal artifacts. This is useful for a
separately generated build-time raster entry pair that shares authored
functions with ordinary runtime shaders. Upload real data for retained
resources; dormant runtime handles need no fake placeholder bindings.

The entire original module (including dormant functions, imports and both
resource variants) is validated under the existing draw limits before
projection. Reachability follows typed entry points and transitive helper
calls, with conservative retention of syntactically referenced resources
and values. The compiler removes only structurally identified dead
function/draw declarations and validates both variants again after
repacking the dense binding/constant layout. Unknown immediate accesses
retain all original value fields. It is not dead-branch optimization or
a way to bypass validation, and does not support selecting multiple
alternative stage pairs or compute. The opt-in report contains
`draw_reflection: entry_reachable_v1`; ordinary imports, offline invocation
without the option, reflection and compiler cache semantics remain
unchanged. Layout IDs still hash the actual reflected ABI; callers must
use the selected artifact's own bindings and draw size.

## Typed GPU-resident compute artifacts

An explicit compute entry with the global invocation builtin is distinct
from the prepared scalar map (which still has a CPU implementation):

```wgsl
struct Row { pos:vec2f, color:vec4f, age:u32, }
@group(0) @binding(0) var<storage,read> seed:array<Row,35>;
@group(0) @binding(1) var<storage,read_write> result:array<Row,35>;
@compute @workgroup_size(7)
fn advance(@builtin(global_invocation_id) id:vec3u) {
    if id.x >= 35u { return; }
    let input=seed[id.x];
    result[id.x]=Row(input.pos+vec2f(0.25,0.5),input.color,input.age+1u);
}
```

The initial profile accepts a single one-dimensional entry, at most eight
dense group-zero fixed storage bindings, 32-bit scalar/vector values and
flat records with checked member layout, stride, count and byte extent.
The typed guard must precede storage access. Writes and reads of writable
storage use the invocation's own array element (and optional static
field/component). Read-only storage may also use an in-range constant
element. All invocation-indexed arrays must cover the guard. Independent
arithmetic and structured conditional statements are allowed; local mutable
storage, helper calls, loops, dynamic value/pointer indexing, atomics, shared
workgroup state, images and indirect dispatch are not part of this profile.
Full Naga validation and typed expression scopes are required. The guard
must dominate every storage address and load (the implicit global address
is not a load); whole-array access and pointer composition/selection are
not permitted. The runtime must still validate actual backend reflection,
buffer role/extent/alignment and conflicting writable aliases between
binding slots. The structural layout ID is informational metadata, not a
substitute for those checks or trusted bytecode verification. No guarantee
that the shader writes every output element is implied.

Vulkan and D3D12 export a distinct little-endian `HCR1` packet (.hcr), not raw
SPIR-V, HDX1, HSP1 or the fixed map. Its eight-word header encodes magic, schema=1,
backend=1 (Vulkan) or 2 (D3D12), workgroup width, guarded invocation extent, binding count, stage
word count and reserved zero. Each dense binding adds seven words: slot,
access (1=read,3=read/write), stride, array count, required byte count and
two words of structural element/stride/count layout ID. Actual validated
SPIR-V or DXIL container words follow, respectively. An imported shader generates `compute_artifact()`,
`workgroup_size()` and `dispatch_extent()`; no CPU fallback is generated.

Vulkan and D3D12 have native resident providers for this restricted profile.
Metal resident shader emission remains unsupported.
For D3D12, `hue shader kernel.huesl --backend d3d12 --dxc <absolute-path>
--out kernel.hcr` uses the same proven typed IR, raw native SRV `t<slot>` or
UAV `u<slot>` in register space zero, SM6.0, and exact compiled PSV descriptor
and thread-group metadata. `.hue` export supports the same generated module
API. Missing/optimized-away slots are conservatively rejected instead of
silently changing the binding ABI. Naga emits byte-offset arithmetic using the
checked source types, stride and member offsets, and DXC produces the actual
code. Raw PSV buffers have no source record layout metadata; PSV is a binding
compatibility check, not an instruction-level proof or independently derived
source layout ID. Existing graphics artifacts and prepared map APIs are unchanged.

The optional RHI v10 resident-compute extension is separate from existing
fixed-map compute capabilities. Query `compute::resident_limits` on the
selected device; old providers, incomplete tables and providers without
resident execution return `unsupported()` and zero limits. No CPU fallback
or automatic backend switch is performed.

Resident buffers use the existing `render::Buffer` handle. Both the
read-only and read/write compute-bound allocations must opt into
`compute::create_storage@` with `storage_read()` or
`storage_read_write()`. Initial data is empty (zero-initialize) or exactly
the requested byte length. Ordinary raster bindings, buffer updates and
`render::destroy_buffer` retain the same buffer identity. A resident
pipeline uses `render::Pipeline`, created with
`compute::create_pipeline@` from a checked `compute_artifact()` packet,
and retired with `compute::destroy_pipeline`. Creation and destruction
are between frames. `compute::dispatch_buffers` records work in an active
frame between raster passes; no CPU map, hidden upload/readback, synchronous
GPU wait or per-dispatch allocation belongs to that API.

The v10 table appends one optional pointer after the exact v9 prefix, with
its own version and required callbacks. Older exact-sized tables are never
read past their declared version. The shared HCR1 parser checks the bounded
wire shape, dense roles, checked byte extents, guarded workgroup count and
SPIR-V magic or DXBC prefix/length, not arbitrary shader behavior. The selected provider is still
responsible for backend bytecode/reflection validation, live owner/role/size/
alignment and no conflicting writable aliases, resource states, barriers
and GPU-fence lifetime. Legacy raw buffers remain device-scoped (their raw
integer IDs alone are not a universal cross-device authority).

Vulkan and D3D12 use the actual native resident tables. Each provider rejects
the other backend discriminator. Metal remains unsupported.

## Sealed indexed compaction (compiler-only)

`hue shader --builtin indexed-compaction --backend vulkan --out indexed.hcp`
(or `--backend d3d12 --dxc <absolute-sdk-path>`) exports the internal fixed
indexed-compaction kernel set. This is not an arbitrary shader input, a new
user-authored workgroup/atomic profile, or a dispatch API. The provider will
own the generated bytecode and the private indirect command storage. No
runtime shader compiler or caller-supplied command arguments are required.
The ordinary `.huesl` resident profile remains unchanged.

The sealed artifact implements stable compaction of nonzero u32 visibility
flags into their original zero-based indices. Host constraints for the
future native provider are `0 <= N <= capacity <= 65536`, mask storage at
least N words and a distinct writable output of capacity words. Groups are
`ceil(N/256)` and at most 256; dispatch count and scatter only for nonempty
input, scan exactly once even for N=0. The three fixed stages use one
256-lane workgroup array of 1024 bytes each, with statically generated uniform
barriers. Stage storage slots are:

- Count: flags SRV 0, tile counts UAV 1 (256 words).
- Scan: tile counts SRV 1, tile offsets UAV 2 (256 words), private five-word
  indexed indirect command UAV 4.
- Scatter: flags SRV 0, offsets SRV 2, visible IDs UAV 3.

All stages have a five-word immediate parameter layout: N, group count,
validated fixed mesh index count, first index and signed base vertex bits.
The native caller supplies the same parameters for all three stages and
validates the fixed mesh index range with the ordinary indexed draw rules.
The scan writes all five command words every time (including zero count):
index count, exact instance count, first index, base vertex bits, zero
firstInstance. The command buffer is never user-visible or writable by a
user shader. This does not establish arbitrary raster-shader indexing safety
beyond the existing trusted graphics artifact boundary.

Proof of the bounded stable rank: every lane initializes its local flag to
0 or 1, including padding outside N. Count uses disjoint pair reductions at
strides 128,64,...,1; by induction each tile count is its exact nonzero sum
and at most 256. Scan uses simultaneous reads before a uniform barrier,
then writes before the next uniform barrier for strides 1,2,...,128. By
induction its inclusive prefix is the sum of preceding entries plus own;
exclusive offset for tile g is inclusive minus that tile's count. Total
sum is at most N, hence at most 65536, with no u32 wrap. Scatter repeats the
same local inclusive scan over immutable flags; for a marked lane its own
inclusive prefix is at least one, so `tile_offset + local_inclusive - 1`
is its unique stable zero-based rank, strictly `< total <= N <= capacity`.
Every rank below total is written exactly once; the untouched tail is not
part of the draw. For all-zero or empty input the always-running scan writes
instance count 0, regardless of old resource contents. The native provider
must enforce an immutable mask for the entire three-stage operation (no
intervening shader or host mutation), count-write to scan-read, offset-write
to scatter-read, indirect-args-write to indirect-command-read, and IDs-write
to shader-read barriers on the selected queue; actual buffer ownership,
roles/size and per-frame retirement/provenance; the compiler artifact alone
is not a runtime execution or arbitrary bytecode proof.

HCP1 is little-endian, schema1, backend1 (SPIR-V) or 2 (DXIL), tile width256,
capacity65536, params words5, stage count3 and reserved zero; three stage
word counts plus reserved zero, then eight u32 words of BLAKE3 identity over
exact generated template source and stage order. Three actual bytecode
stages follow in count/scan/scatter order. The compiler validates full Naga
IR, precise stage resources and shared array type, and independently checks
actual SPIR-V resource/entry/barrier metadata or DXC SM6.0 PSV resource rows
and thread dimensions. No user-supplied program is admitted to the sealed
path. The report records exact source/bytecode hashes and DXC identity. This
stage establishes reproducible offline artifacts only; native execution,
indirect draw, and Perro CPU-to-GPU culling replacement are separate milestones.


## Depth-only graphics artifact class

A graphics module may declare a real void fragment (no result), for example
an alpha-cutout or camera-fade depth prepass. Vertex and fragment entries
remain required; the compiler does not replace the fragment with a vertex-only
pipeline. Existing vertex input/output and typed draw validation apply.
Mesh stages and non-void non-RGBA fragment results are unsupported for this
class.

Depth-only imports produce a distinct `DepthProgram` with
`depth_vertex_*` and `depth_fragment_*` fields. Ordinary color pipeline macros
cannot mistake these fields for a color `Program`. The draw layout carries
a distinct domain identity even when the reflected resources match.
Vulkan offline packets use magic HSD1 instead of HSP1 and D3D12 uses HDD1
instead of HDX1 (same file extension and respective packet layout); the
ordinary HSP/HDX artifact output is unchanged. Existing color reload rejects
the depth magic. Metal, when emitted by the installed Apple toolchain, retains
native MTLB bytes with separate depth-class report and typed import fields.
Compilation alone is not native depth-only pass support; actual RHI provider
capabilities and attachment semantics are separate.

### Checked native Metal texture-only load

On Apple Tier 2 argument tables, texture-only graphics using canonical
textureDimensions (no explicit mip) and textureLoad on a sampled 2D float
texture now have an offline native variant. The Naga Metal binding-array
ReadZeroSkipWrite writer emits an invalid resource-handle ternary when used
inside image-load bounds checks. Hue recognizes only its generated fixed
256-entry texture heap, replaces every read with a typed value-returning
helper, and independently validates that the resulting Naga module contains
no other binding arrays or texture-handle parameters or heap references
outside those compiler-generated helpers. Helpers check the descriptor,
negative coordinates/mips, actual mip count and dimensions before accessing
the image. Restrict on the binding array is enabled only for that proven
subset; image-load checking remains ReadZeroSkipWrite. All other variants
retain the prior policy. Unsupported texture operation combinations are
explicitly rejected rather than weakening safety. Direct paths are unchanged;
native storage and sample/mixed coverage are not extended by this change.

The native M1 test compiles the unmodified PerroC presentation shader, checks
the SDR ACES curve on a nonuniform 4x4 texture in physical top-left order,
and compares direct and native output at persistent texture slots 0 and 255.
A second shader exercises valid and invalid signed/unsigned coordinates and
mips, dimension and nested coordinate reads, stale-handle refusal, and a
raw Tier2 GPU witness with invalid descriptor slots 256 and 4095 returning
zero (the ordinary RHI rejects stale handles before GPU submission).
The ordinary high-level import also builds cold and warm with both offline
variants. No native window presentation claim is made by these tests.
