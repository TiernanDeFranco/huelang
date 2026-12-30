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
