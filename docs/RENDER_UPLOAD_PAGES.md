
## Dynamic frame upload pages (Dec 29)
The Vulkan provider keeps its original 1 MiB/frame fast arena and allocates
additional persistent-mapped pages on demand for out-of-arena slices. Each
frame slot owns its own pages; fence completion precedes resetting cursors
and descriptors. First-fit reuse avoids reallocation; an unused smaller
page can be safely replaced by a larger one before it has any recorded
reference. Driver range limits still apply per logical buffer. No GPU wait,
copy of in-flight storage, device reset or larger fixed allocation is added.
The fixed logical descriptor count (128/frame), 32-bit handle generation
lifetime, and device-idle persistent destruction are not addressed here.

Verified through the actual Perro mixed renderer and both Hue codegens on
RX 7800 XT: 10,000 instances / 20,000 triangles / 1 draw, 8 frames on initial
candidate and 30 consecutive frames on the final candidate with retained
uploads forcibly disabled in benchmark instrumentation. 2,560,012 bytes
streamed every frame, well above the old 1 MiB limit; both bindless and forced
fallback complete all frames. Offscreen readback exactly matches persistent
instance path in each of the four configurations. This is a resource
scalability fix rather than an extraction speed claim; CPU ~14--19 ms in
these 10k scenes. Native provider source is in Hue, not Perro.

## Deferred persistent buffer retirement
Destroying a persistent Vulkan buffer now invalidates its public handle
immediately and tags the allocation with the pending frame fences. A
nonblocking fence poll on destruction/creation, or the normal wait for
a frame slot before reuse, clears completed bits. Only when the last
pending bit clears do we free the allocation; the descriptor slot then
becomes reusable with its original generation history. No vkDeviceWaitIdle
for persistent buffer destruction. The public live-buffer statistic excludes
retired allocations. Textures, samplers, pipelines and target destruction
remain unchanged and can still wait device-wide.

A real Vulkan native integration test tests 300 successive create/draw/
retire cycles in each of bindless and forced fallback. Old handles reject
 both draw and duplicate destroy, all logical-live buffer counts return zero,
 max 2 physical buffers pending, actual red target readback matches after
 retirement, all retirements reaped after readback. Vulkan validation active:
 zero validation errors in all tests; existing calibration lookup warning
 remains. Native sampled-depth regression also passes in both modes.
 tests/native/render_buffer_retire_gpu.c includes the provider directly to
 observe pending counts; compile separately from other provider TUs with
 existing GLFW and Vulkan dependency paths. No public API change.

## Ordinary texture, sampler, and graphics pipeline retirement
The same fence-retirement policy now covers ordinary sampled textures,
samplers and graphics pipelines/layouts. Target-owned texture handles still
reject direct destruction; target slot destruction is unchanged. Texture
creation still synchronously completes the upload (failure recovery also
unchanged), so this removes destruction-side device waits, not upload waits.
Resource stats exclude logically retired native allocations. Target creation
polls completed texture retirements before claiming its attachment slot.
Verified tests/native/render_resource_retire_gpu.c: 300 real create/draw/
retire cycles each in bindless/forced fallback, stale buffer/texture/sampler/
pipeline draw and destruction rejection, exact final red readback, zero
live counts after retirement (one output target texture persists), max
one pending allocation per kind. Both existing 300-frame buffer retirement
and sampled-depth tests pass for both modes with Vulkan validation enabled;
no validation errors, pre-existing calibration lookup warning remains.

## Ordered dirty-range update: public Hue API
Use `std::render::update_buffer@(device, buffer, byte_offset, &bytes)`
inside a frame between passes. The existing persistent handle is retained.
A raw mapped staging slice is suballocated on demand and a GPU copy is
ordered by range-specific synchronization before/after it. Staging-only
copies consume zero shader-visible descriptor slots. Buffer update extension
ABI6 is additive; ABI1â€“5 are still accepted and return unsupported for this
operation. 4-byte offset/size alignment, lifetime, range, and frame/pass state
are checked; rejected calls submit no copy. No vkDeviceWaitIdle, host overwrite
of in-flight storage, or per-update persistent allocation. Persistent buffers
have transfer-destination usage and frame upload arenas have transfer-source
usage. Existing logical upload descriptors unaffected.

Native test on RX 7800 XT, bindless/fallback: one >2 MiB frame with 163
uploads/updates and just one transient descriptor, two actual render passes
read back red then black after intervening range update. 300 consecutive
dirty updates each (600 total), stale/transient/out-of-range/misaligned/
idle/inside-pass rejection, earlier ABI rejection, exact final red output,
no Vulkan validation errors (existing calibration warning). Existing buffer
retirement and sampled depth tests both pass. Real Hue example
examples/render_buffer_update verified with 44 functions, 19 independently
proven functions, 25 conditional foreign-boundary functions, zero unchecked
or rejected functions; actual C/Cranelift bindless/fallback executions
passed (validation layers unavailable in Hue example execution; native
test had them enabled). User-facing API in Hue; only its Vulkan driver copy
and fence interaction lives in native C.

## Render target retirement
A destroyed target invalidates its target and sampled color/depth handles
immediately, while the native attachment allocations and descriptor slots
remain alive until their last frame fence. Owner attachment retirement uses
a distinct marker rather than independent texture retirement, so sampled
depth and private depth are freed exactly once with their target. The
reaper also runs before target or ordinary texture creation. No device-wide
wait in normal target destruction. Synchronous CPU readback still waits;
a failed submitted readback retains its staging until shutdown/recovery
rather than freeing in-flight resources, and rejects further use of the
failed device. Readback error recovery was reviewed, not fault-injected.

Native Vulkan validation test 200 target create/draw/sample/retire cycles
each in bindless/forced fallback (400 total), alternating sampled-depth
and private-depth targets; stale target/color/depth checks, ownership
refusal, final red pixel output, live texture counts and pending slots
verified. Existing sampled-depth and 600 dirty-buffer update frames pass
both binding modes. No validation errors, pre-existing calibration lookup
warning remains. Only swapchain lifecycle, exceptional device recovery
and explicit synchronous readback still use device/queue waits among these
render resource lifetime operations.

## Fallback descriptor reuse
The fallback Vulkan provider now interns immutable descriptor sets by
pipeline set-layout identity and exact generation-tagged handles, per
in-flight frame. Every draw still validates resource lifetimes, active
render-target conflicts, and sampled-depth layout before cache lookup.
Reset is paired with the existing fence-protected pool reset. Bindless
does not change. Nonresource push constants are independent of the
descriptor key. A bounded hash table uses exact key equality on collisions.

Before: 256 descriptor-bearing draws exhausted the fallback pool regardless
of repeated resources. After: native 1,024 alternating texture draws plus
target passes use exactly two descriptor sets; original provider reproduces
capacity exceeded (-5); candidate passes 200 target creation/sampling/
retirement cycles per mode and 300 dirty buffer update cycles per mode.
Final red pixel, stale handles and target lifetime checked; validation
enabled, no errors. Distinct combinations remain capped at 256 sets/frame;
growing pool pages is next, not a consequence of this cache.

## Linear HDR offscreen targets (backend ABI 7)
RGBA16_FLOAT targets now preserve scene radiance above 1, with explicit
format-matched graphics pipeline creation (target_raster_pipeline macro).
The Vulkan attachment and pipelines declare the exact format and reject
incompatible binds before recording. Readback uses 8-byte native binary16
pixels with padded row bounds rather than treating them as RGBA8; old
providers reject the new format and existing 8-bit API remains intact.
Target lifetime is unchanged. Existing clear API is still [0,1];
arbitrary light radiance is written by shaders. This is offscreen HDR,
not HDR-monitor presentation or a built-in tone mapper.

Actual HueSL emits (4.0,0.5,0.25,1.0), exact half-float readback; sampling
into sRGB output gives (255,188,137), native validation enabled in both
bindless/fallback, no errors. Wrong format binds and undersized readback
refused. 400 previous target retirement cycles and descriptor reuse
regressions pass; mock core targets pass. Actual Hue example executes in
both compiler backends and both resource modes, 68 conditional native
sites, zero unchecked/rejected; validation unavailable for those example
executions, independently enabled for C native tests.
Next: Perro-authored linear scene render and ACES display shader before UI.

## Growing fallback descriptor pages
Unique resource combinations no longer hit a fixed 256-set frame limit.
Each in-flight frame owns a growable array of 256-set Vulkan pools; the
descriptor hash table grows at half load and rehashes immutable entries.
Allocation/overflow errors are explicit. Existing sets never move or reset
during recording; pages are retained and reset only on that frame's
completed fence. Driver pool exhaustion/fragmentation on a nonempty page
advances to another page, while failure on an empty page is returned.
Bindless does not allocate fallback pages or hash tables.

Native Vulkan test: six frames, 1,024 genuinely distinct combinations of
32 textures x 32 samplers, 2,049 draws/frame including repeated keys;
four pages per fallback frame reused without growing further. Reference
old provider fails at 256 with capacity exceeded. Output center red,
both modes validation enabled/no errors. Previous 1,024 alternating draws/
target retirement, HDR and buffer-update regressions pass both modes.
Limits from resource handles, shader-visible bindless heaps and device
memory remain separate; no claim of infinite resources.

## Opt-in per-pass GPU timings (2026-12-29)
Set HUE_RHI_PROFILE_PASSES (presence enables it). The provider allocates
additional timestamp slots only in profiling mode, records target or swap
pass top/bottom timestamps, resolves the completed frame slot after waiting
for its existing fence, logs GPU_PASS index/target/ns. No extra GPU wait.
Up to 64 render passes per frame; frames over budget omit per-pass output.
The intervals can include overlap and pipeline barriers; do not sum them
as disjoint GPU execution or compare them as exact scope matches to another engine.
Normal full-frame timestamp remains unchanged. Native HDR raw/readback
and final SDR output passed with Vulkan validation both descriptor modes.

## Vulkan terminal queue completion

A terminal device or unresolved accepted transfer cannot retire live buffers,
textures, target attachments or pipelines merely because the ordinary
graphics frame fences indicate completion. New recording/resource work is
rejected after terminal failure. Existing texture/readback staging and
their device-owned source/destination resources are retained until safe
completion is established. Device-lost errors mark the device terminal.

Shutdown checks the acquired-image semaphore consume submission, then
the actual device-idle and outstanding presentation-fence result. Success
or confirmed device loss permits normal Vulkan object release. An unknown
live-queue result retains the entire affected device/instance and resources
until process teardown, detaching the debug messenger and caller callbacks;
normal successful frames and ordinary resource retirement are unchanged.
The retained instance context has no caller callback authority even if
an instance creation/destruction pNext diagnostic is invoked.
Vulkan's existing `vkDeviceWaitIdle` has no timeout; this does not claim
bounded driver wait time, nor a new asynchronous recovery interface.

### Vulkan resident compute (ABI 10)

The resident table is available on a selected Vulkan graphics queue with compute capability. Storage creation is an explicit allocation of device-local storage, initialized exactly once by a transfer or zero fill. Dispatch only updates preallocated immutable descriptor sets and records barriers/compute into the existing frame command buffer; no host mapping, CPU readback, allocation or submit/wait is required by dispatch. Each frame slot owns its descriptor sets until its real fence completes. The provider permits 64 total resident dispatches per frame and 16 live resident pipelines, subject to actual physical limits; creation/destruction are between frames, never while recording.

HCR1 remains a trusted compiler artifact, not a proof of arbitrary hand-crafted SPIR-V. Native reflection independently cross-checks a bounded SPIR-V 1.6 module's selected compute entry, execution shape, actual storage variables and bindings, access decorations, fixed array count/stride and scalar/vector/flat record member byte coverage. The opaque source layout ID is informational; SPIR-V omits the original WGSL record-span/alignment metadata needed to recompute it exactly. This metadata check does not validate every instruction or re-prove compiler bounds/independence. Unsupported metadata and a SPIR-V ID bound above 32768 are rejected.

New resident buffer and pipeline handles use per-slot monotonic atomic issuance in a reserved generation range, unique among simultaneously live devices of the same loaded Vulkan backend module. Conventional persistent buffer generations stop at the lower half of the former range (131071 issued generations per slot); resident retirement restores the saved ordinary generation. Transient handles are unchanged. Exhausted generation counters never wrap. These guarantees do not extend to arbitrary fabricated handles, legacy resources or independently loaded backend modules. Existing physical GPU and old provider ABI semantics are unchanged. Resident bindings require explicitly resident storage; writable alias conflicts, wrong role/mode/group count, invalid owner and stale handles fail without command recording. Graphics binds the same persistent buffer via ordinary read-only storage descriptors, without CPU round trips. No indirect dispatch, arbitrary writable bindless, async queue, image compute or CPU fallback is provided by this milestone.

### D3D12 resident compute (ABI 10)

D3D12 uses the same HCR1 typed storage contract with backend=2 DXIL. The
provider independently validates the exact CS6.0/PSV native descriptor rows,
thread-group dimensions, resource types/registers/space and bytecode
container. Raw DXIL reflection cannot reconstruct WGSL record layout; the
compiler's verified type/offset lowering is the trusted artifact boundary.
Native storage uses device-local DEFAULT buffers and explicit UAV flags for
writable roles; creation uses the existing accepted graphics fence and
frame-held staging/destination. No buffer handle publishes if completion
is unproved. Empty initial bytes use the same creation-time zero upload.

D3D12 appends 1024 descriptors to the existing shader-visible resource heap
(2 frame slots x 64 dispatches x 8 maximum bindings); ordinary buffer and
texture descriptor indices and graphics root layout are unchanged. The
resident root uses one descriptor table with dense slot-specific raw SRV
or UAV rows. Each frame slot's resident cursor resets only after its
accepted fence completes. Every dispatch validates actual handle owner,
role, alignment, required extent, exact group count and conflicting writable
aliases before writing any descriptors or recording commands. Read-only
buffers remain in GENERIC_READ; writable ones transition to UAV and back
to GENERIC_READ, ordering writes before future compute, graphics, index
and ordinary buffer updates. No new heap switching, host mapping, readback,
queue submission, synchronous wait or provider allocation during dispatch.

Resident D3D12 handles use globally issued per-slot generations in
[0x30000,0x3ffff] within the same loaded provider module. Ordinary persistent
buffers use lower generations through 0x1ffff; resident retirement restores
the saved ordinary counter. Transients retain their existing generation
range. Exhausted counters do not wrap. The existing accepted-fence deferred
release protects resident buffers and pipeline/root state until execution
is complete. A live unknown queue retains the terminal device and detaches
caller log authority. These guarantees exclude fabricated handles, legacy
raw resources across devices, and independently loaded backend modules.
No indirect dispatch, atomics/workgroup or writable bindless feature is
introduced.
