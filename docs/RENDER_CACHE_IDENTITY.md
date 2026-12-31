# Local GPU cache compatibility
Use `std::render::cache_identity@(device, &mut identity)` with a live device
and a `CacheIdentity` output. This query runs only on demand (no driver
identity queries at device startup). It uses the ordinary allocation marker
because a backend such as D3D12 may load a native module and allocate/release
private COM interfaces. Zero means success; unsupported (or any other
error) clears the output and means the persistent GPU-derived cache is not
safe to reuse. Rendering remains available if identity reporting is unavailable.

Schema 1 describes the **actual selected provider**, not the machine or user.
Compare/version and serialize fields explicitly in a fixed byte order, never
native padding. Include the backend, every returned field, exact selected shader
artifacts, renderer/compiler version or content hash, platform/runtime identity,
bake inputs and format settings in a **local** content cache key. This is a
conservative compatibility discriminator, not a promise of bit-identical
floating-point output or immunity to driver bugs. Incomplete information must
not be converted into a shared persistent cache key.

- Vulkan requires the existing core Vulkan 1.3 device. The driver property
  chain is core 1.2. It reports raw vendor/device/API/driver values, Khronos
  driver implementation ID and packed conformance version (major/minor/
  subminor/patch, high to low byte), pipeline cache UUID, the selected
  bindless mode, and compute/mesh/BC capabilities. No device UUID, driver UUID,
  bus address or LUID is returned. The pipeline cache UUID identifies cache
  compatibility, not an individual GPU.
- D3D12 reports the selected adapter's vendor/device/subsystem/revision,
  D3D API generation (12), DXCore driver version and KMD model version
  (raw numeric driver implementation), supported feature level, shader model
  up to the current Hue DXIL SM6.5 ceiling, resource binding tier, node count
  and bindless mode. DXCore is loaded only from System32, with no new DLL
  link dependency; adapter lookup uses the selected LUID internally and
  never returns it. If DXCore or the required property query is unavailable,
  the identity is unsupported. There is no guessed registry/driver fallback.
- Metal and legacy providers currently return unsupported. A registryID
  alone does not identify driver compatibility.

Unused backend-specific fields are zero. RHI extension v9 appends the optional
cache identity callback; new core dispatchers preserve exact-size ABI 1–8
tables. Consumers must not read v9 fields from older tables. Distribute the
matching core/provider when using v9 (older cores reject newer ABI numbers).
