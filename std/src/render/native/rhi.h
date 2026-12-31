#ifndef HUE_RHI_H
#define HUE_RHI_H

#include <stddef.h>
#include <stdint.h>

#define RHI_BACKEND_ABI_VERSION 1u
#define RHI_BACKEND_LEGACY_EXT_ABI_VERSION 2u
#define RHI_BACKEND_TEXTURE_CHAIN_ABI_VERSION 3u
#define RHI_BACKEND_INDEXED_ABI_VERSION 4u
#define RHI_BACKEND_EXT_ABI_VERSION 5u
#define RHI_BACKEND_BUFFER_UPDATE_ABI_VERSION 6u
#define RHI_BACKEND_TARGET_FORMAT_ABI_VERSION 7u
#define RHI_BACKEND_FILE_RELOAD_ABI_VERSION 8u
#define RHI_BACKEND_CACHE_IDENTITY_ABI_VERSION 9u
#define RHI_BACKEND_RESIDENT_COMPUTE_ABI_VERSION 10u
#define RHI_BACKEND_COMPACTED_DRAW_ABI_VERSION 11u
#define RHI_MAX_PUSH_CONSTANTS 128u
#define RHI_MAX_AUTO_BIND 16u
#define RHI_HANDLE_SLOT_MASK 0xfffu

typedef struct rhi rhi_t;
typedef struct rhi_backend rhi_backend_t;

/* Zero is invalid. Handles belong to their originating device. */
typedef uint32_t rhi_buffer_t;
typedef uint32_t rhi_texture_t;
typedef uint32_t rhi_sampler_t;
typedef uint32_t rhi_pipeline_t;

typedef int32_t rhi_result_t;
enum {
    RHI_OK = 0,
    RHI_SKIP = 1,
    RHI_ERROR_INVALID_ARGUMENT = -1,
    RHI_ERROR_INVALID_STATE = -2,
    RHI_ERROR_UNSUPPORTED = -3,
    RHI_ERROR_OUT_OF_MEMORY = -4,
    RHI_ERROR_LIMIT = -5,
    RHI_ERROR_BACKEND = -6,
    RHI_ERROR_INVALID_HANDLE = -7
};

enum {
    RHI_RESOURCE_BUFFER = 0,
    RHI_RESOURCE_TEXTURE = 1,
    RHI_RESOURCE_SAMPLER = 2,
    RHI_RESOURCE_PIPELINE = 3
};

enum { RHI_FILTER_NEAREST, RHI_FILTER_LINEAR };
enum { RHI_ADDRESS_REPEAT, RHI_ADDRESS_CLAMP };
enum {
    RHI_TEXTURE_RGBA8_SRGB = 0,
    RHI_TEXTURE_BC1_SRGB = 1,
    RHI_TEXTURE_BC3_SRGB = 2,
    RHI_TEXTURE_RGBA8_UNORM = 3
};

typedef void (*rhi_log_fn)(void *user, const char *message);
/* The Vulkan callback returns VkResult and writes a VkSurfaceKHR through out_surface. */
typedef int32_t (*rhi_create_surface_fn)(void *user, void *instance, void *out_surface);
typedef void (*rhi_get_extent_fn)(void *user, uint32_t *width, uint32_t *height);

typedef struct rhi_surface_desc {
    const char *const *extensions;
    uint32_t extension_count;
    rhi_create_surface_fn create;
    rhi_get_extent_fn extent;
    void *user;
    void *win32_hwnd;
    void *win32_hinstance;
} rhi_surface_desc_t;

typedef struct rhi_device_desc {
    const rhi_backend_t *backend;
    void *backend_user;
    uint32_t force_bindful_fallback;
    uint32_t enable_validation;
    rhi_log_fn log;
    void *log_user;
    rhi_surface_desc_t surface;
} rhi_device_desc_t;

typedef struct rhi_buffer_desc {
    size_t size;
    const void *data;
} rhi_buffer_desc_t;

typedef struct rhi_texture_desc {
    uint32_t width;
    uint32_t height;
    const void *rgba8;
} rhi_texture_desc_t;

typedef struct rhi_sampler_desc {
    uint32_t filter;
    uint32_t address;
} rhi_sampler_desc_t;

typedef struct rhi_auto_bind {
    uint32_t push_offset;
    uint8_t slot;
    uint8_t resource_type;
} rhi_auto_bind_t;

typedef struct rhi_shader_desc {
    const uint32_t *bindless_spirv;
    size_t bindless_size;
    const uint32_t *fallback_spirv;
    size_t fallback_size;
    const rhi_auto_bind_t *auto_bind;
    uint32_t auto_bind_count;
    const void *backend_data;
    size_t backend_data_size;
} rhi_shader_desc_t;

typedef struct rhi_pipeline_desc {
    rhi_shader_desc_t vertex;
    rhi_shader_desc_t fragment;
    const rhi_auto_bind_t *auto_bind;
    uint32_t auto_bind_count;
    uint32_t push_size;
    uint32_t depth_test;  /* Nonzero enables LESS testing and depth writes. */
    uint32_t alpha_blend; /* Nonzero blends straight alpha over the target. */
} rhi_pipeline_desc_t;

/* Explicit depth, winding, culling and blending for triangle-list shaders.
 * Existing pipeline descriptor and providers retain their old semantics. */
enum { RHI_DEPTH_OFF, RHI_DEPTH_LESS, RHI_DEPTH_LESS_EQUAL, RHI_DEPTH_EQUAL,
       RHI_DEPTH_GREATER, RHI_DEPTH_GREATER_EQUAL, RHI_DEPTH_NOT_EQUAL, RHI_DEPTH_ALWAYS };
enum { RHI_BLEND_OPAQUE, RHI_BLEND_STRAIGHT, RHI_BLEND_PREMULTIPLIED, RHI_BLEND_ADDITIVE };
enum { RHI_CULL_NONE, RHI_CULL_BACK, RHI_CULL_FRONT };
enum { RHI_FRONT_CCW, RHI_FRONT_CW };
/* Color attachment formats. The 8-bit variants retain the surface's
 * channel order; RGBA16_FLOAT is a linear offscreen target. */
enum { RHI_TARGET_FORMAT_RGBA8_UNORM = 0, RHI_TARGET_FORMAT_RGBA8_SRGB = 1,
       RHI_TARGET_FORMAT_RGBA16_FLOAT = 2, RHI_TARGET_FORMAT_R8_UNORM = 3,
       /* Pipeline-only sentinel, never a color target allocation format. */
       RHI_TARGET_FORMAT_DEPTH_ONLY_D32 = 4 };
enum { RHI_TARGET_CAP_R8_COLOR_ONLY = 1u, RHI_TARGET_CAP_DEPTH_ONLY_D32 = 2u,
       RHI_TARGET_CAP_LOAD_PRESERVE = 4u };
typedef struct rhi_raster_state {
    uint32_t depth_compare, depth_write, blend_mode, cull_mode, front_face;
} rhi_raster_state_t;

typedef struct rhi_pass_desc {
    float clear_color[4];
} rhi_pass_desc_t;

/* Every callback is required. The table must outlive its devices.
 * Input data is borrowed for the call; init's backend_user, surface user and
 * log user can be retained by the backend. A failed init releases partial
 * state. shutdown must also accept an unfinished frame or pass.
 * create_pipeline receives merged reflection in the pipeline table and empty
 * per-stage tables. upload_buffer can run during a frame or an open pass.
 * end_frame consumes an open frame on error too.
 * RHI_SKIP from begin_frame leaves the device idle. */
struct rhi_backend {
    uint32_t abi_version;
    rhi_result_t (*init)(const rhi_device_desc_t *desc, void **out_state);
    void (*shutdown)(void *state);
    uint32_t (*is_bindless)(const void *state);
    rhi_result_t (*create_buffer)(void *, const rhi_buffer_desc_t *, rhi_buffer_t *);
    rhi_result_t (*create_texture)(void *, const rhi_texture_desc_t *, rhi_texture_t *);
    rhi_result_t (*create_sampler)(void *, const rhi_sampler_desc_t *, rhi_sampler_t *);
    rhi_result_t (*create_pipeline)(void *, const rhi_pipeline_desc_t *, rhi_pipeline_t *);
    rhi_result_t (*destroy_buffer)(void *, rhi_buffer_t);
    rhi_result_t (*destroy_texture)(void *, rhi_texture_t);
    rhi_result_t (*destroy_sampler)(void *, rhi_sampler_t);
    rhi_result_t (*destroy_pipeline)(void *, rhi_pipeline_t);
    rhi_result_t (*upload_buffer)(void *, const void *, size_t, rhi_buffer_t *);
    rhi_result_t (*begin_frame)(void *);
    rhi_result_t (*begin_pass)(void *, const rhi_pass_desc_t *);
    rhi_result_t (*set_pipeline)(void *, rhi_pipeline_t);
    rhi_result_t (*push_constants)(void *, const void *, uint32_t);
    rhi_result_t (*draw)(void *, uint32_t vertex_count, uint32_t first_vertex);
    rhi_result_t (*end_pass)(void *);
    rhi_result_t (*end_frame)(void *);
};

typedef struct rhi_capabilities {
    uint32_t bindless, compute, mesh_shaders, timestamps;
    uint32_t max_texture_size, max_workgroup_size, max_workgroups, max_mesh_groups;
    uint32_t max_buffers, max_textures, max_samplers, max_pipelines;
    uint32_t upload_capacity, max_frame_uploads, max_fallback_draws, rgba8_srgb;
    uint64_t local_heap_bytes, local_budget_bytes, local_usage_bytes;
    uint32_t bc_compression;
} rhi_capabilities_t;

/* Local cache compatibility facts, never a serial number or per-device UUID.
 * Serialize fields, not native struct padding. Zero on unsuccessful query. */
#define RHI_CACHE_IDENTITY_SCHEMA 1u
#define RHI_CACHE_IDENTITY_VULKAN 1u
#define RHI_CACHE_IDENTITY_D3D12 2u
#define RHI_CACHE_FEATURE_COMPUTE 1u
#define RHI_CACHE_FEATURE_MESH 2u
#define RHI_CACHE_FEATURE_BC 4u
typedef struct rhi_cache_identity {
    uint32_t schema, backend, vendor_id, device_id, subsystem_id, revision;
    uint32_t api_version, driver_implementation, driver_conformance;
    uint32_t feature_level, shader_model, binding_tier, node_count;
    uint32_t bindless, feature_flags, reserved;
    uint64_t driver_version;
    uint8_t pipeline_cache_uuid[16];
} rhi_cache_identity_t;

typedef struct rhi_stats {
    uint64_t draws, triangles, uploaded_bytes, pipeline_switches, gpu_ns;
    uint32_t uploads, upload_available, descriptor_sets, limit_hits;
    uint32_t buffers, textures, samplers, pipelines;
} rhi_stats_t;

/* GPU-resident storage roles, not a new buffer handle type. Both roles
 * retain ordinary shader-read/index/copy use and destroy_buffer ownership.
 * Writable storage opts into the provider's GPU-write capable allocation.
 * For resident bindings, BOTH read and read/write buffers must be created
 * via the opt-in entry, so the provider can establish owner and access facts. */
enum { RHI_STORAGE_READ = 1u, RHI_STORAGE_WRITE = 2u };
#define RHI_RESIDENT_MAX_BINDINGS 8u
#define RHI_RESIDENT_MAX_STORAGE_BYTES (256u*1024u*1024u)
#define RHI_RESIDENT_MAX_INVOCATIONS (16u*1024u*1024u)
#define RHI_RESIDENT_MAX_WORKGROUP_SIZE 256u
#define RHI_RESIDENT_MAX_GROUPS 65535u
#define RHI_RESIDENT_COMPUTE_TABLE_VERSION 1u

typedef struct rhi_storage_desc {
    size_t size;
    const void *data; /* NULL means zero initialize; otherwise exactly size bytes. */
    uint32_t access; /* READ or READ|WRITE, no implicit writable fallback. */
} rhi_storage_desc_t;

typedef struct rhi_resident_limits {
    uint32_t max_bindings, max_storage_bytes, max_workgroup_size, max_workgroups;
    uint32_t max_pipelines, max_dispatches_per_frame;
} rhi_resident_limits_t;

/* Complete optional table. Every callback must exist for support.
 * Creation/destruction are idle-only. Dispatch uses the existing recording
 * command stream between passes; it must not perform CPU buffer readback,
 * implicit host copies, per-dispatch allocation or a synchronous GPU wait.
 * Backend independently validates actual shader packet reflection, live
 * owner/role/size/alignment of each buffer, no conflicting writable alias,
 * group count and retirement; no pointer/callback authority is implied.
 * Pipeline and buffer handles remain the existing device-scoped types. */
typedef struct rhi_resident_compute_backend {
    uint32_t abi_version;
    rhi_result_t (*limits)(const void *, rhi_resident_limits_t *);
    rhi_result_t (*create_storage)(void *, const rhi_storage_desc_t *, rhi_buffer_t *);
    rhi_result_t (*create_pipeline)(void *, const uint32_t *, size_t, rhi_pipeline_t *);
    rhi_result_t (*dispatch)(void *, rhi_pipeline_t, const rhi_buffer_t *, uint32_t, uint32_t);
    rhi_result_t (*destroy_pipeline)(void *, rhi_pipeline_t);
} rhi_resident_compute_backend_t;

/* Sealed stable indexed instance compaction. The provider owns the fixed
 * count/scan/scatter shader and indirect command, never supplied by callers.
 * A plan is a Pipeline handle in a distinct namespace, not a raster pipeline. */
#define RHI_COMPACTED_DRAW_TABLE_VERSION 1u
#define RHI_COMPACTED_DRAW_MAX_CANDIDATES 65536u
typedef struct rhi_compaction_limits {
    uint32_t max_candidates, max_plans;
} rhi_compaction_limits_t;
typedef struct rhi_compacted_draw_backend {
    uint32_t abi_version;
    rhi_result_t (*limits)(const void *, rhi_compaction_limits_t *);
    rhi_result_t (*prepare)(void *, rhi_buffer_t, uint32_t, uint32_t, int32_t, uint32_t, rhi_pipeline_t *);
    rhi_result_t (*compact)(void *, rhi_pipeline_t, rhi_buffer_t, rhi_buffer_t, uint32_t);
    rhi_result_t (*draw)(void *, rhi_pipeline_t, uint32_t);
    rhi_result_t (*destroy)(void *, rhi_pipeline_t);
} rhi_compacted_draw_backend_t;

/* Version 1 has only the core table. Version 2 ends at pipeline_live.
 * Version 3 appends texture_chain; version 4 appends indexed draws.
 * Version 5 adds explicit raster pipelines. Version 6 appends buffer updates.
 * Version 7 adds target format pipelines. Version 8 separates SPIR-V file
 * reload from prewarmed pipeline liveness. Version 9 appends cache identity.
 * Version 10 appends an optional resident compute table pointer.
 * Version 11 appends an optional compacted indexed draw table pointer.
 * All callbacks are optional. */
typedef struct rhi_backend_ext {
    rhi_backend_t core;
    const struct rhi_target_backend *targets;
    void (*capabilities)(const void *, rhi_capabilities_t *);
    void (*stats)(const void *, rhi_stats_t *);
    rhi_result_t (*name)(void *, uint32_t, uint32_t, const char *);
    rhi_result_t (*marker)(void *, const char *);
    rhi_result_t (*compute_create)(void *, const uint32_t *, size_t, uint32_t, uint32_t, uint32_t *);
    rhi_result_t (*compute_run)(void *, uint32_t, const uint32_t *, uint32_t *, uint32_t);
    rhi_result_t (*compute_destroy)(void *, uint32_t);
    rhi_result_t (*mesh_create)(void *, const rhi_pipeline_desc_t *, rhi_pipeline_t *);
    rhi_result_t (*mesh_draw)(void *, uint32_t, uint32_t);
    uint32_t (*pipeline_live)(void *, uint32_t);
    rhi_result_t (*texture_chain)(void *, uint32_t width, uint32_t height,
                                 uint32_t format, uint32_t levels, const void *,
                                 size_t, rhi_texture_t *);
    rhi_result_t (*draw_indexed)(void *, rhi_buffer_t, uint32_t, uint32_t, int32_t, uint32_t, uint32_t);
    rhi_result_t (*create_raster_pipeline)(void *, const rhi_pipeline_desc_t *, const rhi_raster_state_t *, rhi_pipeline_t *);
    rhi_result_t (*update_buffer)(void *, rhi_buffer_t, size_t, const void *, size_t);
    rhi_result_t (*create_target_raster_pipeline)(void *, const rhi_pipeline_desc_t *, const rhi_raster_state_t *, uint32_t, rhi_pipeline_t *);
    /* Read only for v8+. Older pipeline_live callbacks implied SPIR-V reload. */
    uint32_t spirv_file_reload;
    /* Read only for v9+. */
    rhi_result_t (*cache_identity)(const void *, rhi_cache_identity_t *);
    /* Read only for v10+. Table has its own version; NULL is unsupported. */
    const rhi_resident_compute_backend_t *resident_compute;
    /* Read only for v11. NULL is unsupported. */
    const rhi_compacted_draw_backend_t *compacted_draw;
} rhi_backend_ext_t;

const rhi_backend_ext_t *rhi_extensions(const rhi_t *rhi);
rhi_result_t rhi_capabilities(const rhi_t *rhi, rhi_capabilities_t *out);
uint32_t rhi_target_capabilities(const rhi_t *rhi);
rhi_result_t rhi_cache_identity(const rhi_t *rhi, rhi_cache_identity_t *out);
rhi_result_t rhi_stats(const rhi_t *rhi, rhi_stats_t *out);
/* Ordered persistent buffer update between passes, 4-byte-aligned range.
 * Input copied before return, GPU copy ordered with earlier/later draws. */
rhi_result_t rhi_update_buffer(rhi_t *, rhi_buffer_t, size_t offset, const void *, size_t);
rhi_result_t rhi_name(rhi_t *rhi, uint32_t type, uint32_t handle, const char *name);
rhi_result_t rhi_marker(rhi_t *rhi, const char *name);
rhi_result_t rhi_create_compute(rhi_t *, const uint32_t *words, size_t bytes,
                                uint32_t width, uint32_t capacity, uint32_t *out);
rhi_result_t rhi_run_compute(rhi_t *, uint32_t handle, const uint32_t *in, uint32_t *out, uint32_t count);
rhi_result_t rhi_destroy_compute(rhi_t *, uint32_t handle);
/* No CPU fallback. Query returns UNSUPPORTED and a zero descriptor for
 * old/incomplete/unsupported providers. The HCR1 packet and buffers are
 * borrowed for the respective calls; all GPU lifetimes are provider-owned.
 * Storage uses regular destroy_buffer, update_buffer and graphics binding. */
rhi_result_t rhi_resident_limits(const rhi_t *, rhi_resident_limits_t *);
rhi_result_t rhi_create_resident_storage(rhi_t *, const rhi_storage_desc_t *, rhi_buffer_t *);
rhi_result_t rhi_create_resident_pipeline(rhi_t *, const uint32_t *words, size_t bytes, rhi_pipeline_t *);
rhi_result_t rhi_dispatch_resident(rhi_t *, rhi_pipeline_t, const rhi_buffer_t *bindings, uint32_t count, uint32_t groups_x);
rhi_result_t rhi_destroy_resident_pipeline(rhi_t *, rhi_pipeline_t);
/* One plan records one compact and at most one draw per actual frame.
 * Persistent mesh index range is fixed; providers validate live resources.
 * Mask/IDs are distinct resident storage buffers. Zero count clears the
 * private indirect instance count. The chosen reflected push field must
 * bind the same current, unmodified output IDs. No CPU fallback or readback. */
rhi_result_t rhi_compaction_limits(const rhi_t *, rhi_compaction_limits_t *);
rhi_result_t rhi_prepare_compacted_draw(rhi_t *, rhi_buffer_t, uint32_t index_count,
    uint32_t first_index, int32_t base_vertex, uint32_t capacity, rhi_pipeline_t *);
rhi_result_t rhi_compact_indices(rhi_t *, rhi_pipeline_t, rhi_buffer_t mask,
    rhi_buffer_t visible_ids, uint32_t count);
rhi_result_t rhi_draw_indexed_compacted(rhi_t *, rhi_pipeline_t, uint32_t visible_push_offset);
rhi_result_t rhi_destroy_compacted_draw(rhi_t *, rhi_pipeline_t);
rhi_result_t rhi_create_mesh_pipeline(rhi_t *, const rhi_pipeline_desc_t *graphics,
                                      const rhi_shader_desc_t *mesh, rhi_pipeline_t *out);
rhi_result_t rhi_draw_mesh(rhi_t *, uint32_t groups, uint32_t fallback_vertices);
/* Draw u32 indices in a live GPU buffer; range checked by backend. Shader
 * vertex data and base-vertex-adjusted index validity remain caller contracts. */
rhi_result_t rhi_draw_indexed(rhi_t *, rhi_buffer_t indices, uint32_t index_count,
                              uint32_t first_index, int32_t base_vertex,
                              uint32_t instance_count, uint32_t first_instance);

/* Single-threaded recording. Create and destroy persistent resources between
 * frames. Ordinary buffers are shader-read-only; v10 opt-in resident
 * storage can be shader-written only by its checked compute API. Uploads are usable only in their
 * issuing frame and can be made inside a pass. The caller supplies in-bounds
 * shader data and vertex ranges. A Vulkan pass clears depth to 1.0.
 * Vulkan shaders use entry point "main"; SPIR-V lengths are in bytes.
 * Fallback reflection must match every shader resource in set 0. Reflected
 * handles are also generation-checked in the Vulkan bindless path. Bindless
 * shaders index the global arrays with (handle & RHI_HANDLE_SLOT_MASK);
 * unreflected accesses must supply live handles of the correct kind.
 * Shader and pipeline reflection tables merge by slot; identical rows
 * may appear in both stages. Push sizes and reflected offsets are multiples
 * of four. For a nonzero Vulkan pipeline push_size, supply exactly that many
 * bytes after setting the pipeline and before drawing. The data can be reused
 * across draws until the pipeline is set again. Texture input is tightly packed
 * RGBA8 sRGB. */
const rhi_backend_t *rhi_vulkan_backend(void);
/* Experimental Windows offscreen provider; shader backend_data contains DXIL. */
const rhi_backend_t *rhi_d3d12_backend(void);
const char *rhi_result_string(rhi_result_t result);
rhi_result_t rhi_init(const rhi_device_desc_t *desc, rhi_t **out);
void rhi_shutdown(rhi_t *rhi);
uint32_t rhi_is_bindless(const rhi_t *rhi);
/* Native diagnostics only: borrow provider state if the exact backend owns
 * the device. The borrowed state expires on shutdown. */
const void *rhi_backend_state_if(const rhi_t *rhi,const rhi_backend_t *backend);
rhi_result_t rhi_create_buffer(rhi_t *rhi, const rhi_buffer_desc_t *desc, rhi_buffer_t *out);
rhi_result_t rhi_create_texture(rhi_t *rhi, const rhi_texture_desc_t *desc, rhi_texture_t *out);
/* Levels are tightly packed largest first. Each axis halves toward 1. RGBA8
 * uses four bytes per texel. BC1/BC3 use 8/16 bytes per 4x4 block, rounding
 * up at each edge. The byte length must match the specified levels exactly. */
rhi_result_t rhi_create_texture_chain(rhi_t *rhi, uint32_t width, uint32_t height,
                                      uint32_t format, uint32_t levels, const void *data,
                                      size_t size, rhi_texture_t *out);
rhi_result_t rhi_create_sampler(rhi_t *rhi, const rhi_sampler_desc_t *desc, rhi_sampler_t *out);
rhi_result_t rhi_create_pipeline(rhi_t *rhi, const rhi_pipeline_desc_t *desc, rhi_pipeline_t *out);
rhi_result_t rhi_create_raster_pipeline(rhi_t *rhi, const rhi_pipeline_desc_t *desc,
                                       const rhi_raster_state_t *state, rhi_pipeline_t *out);
rhi_result_t rhi_create_target_raster_pipeline(rhi_t *, const rhi_pipeline_desc_t *, const rhi_raster_state_t *, uint32_t format, rhi_pipeline_t *);
rhi_result_t rhi_destroy_buffer(rhi_t *rhi, rhi_buffer_t buffer);
rhi_result_t rhi_destroy_texture(rhi_t *rhi, rhi_texture_t texture);
rhi_result_t rhi_destroy_sampler(rhi_t *rhi, rhi_sampler_t sampler);
rhi_result_t rhi_destroy_pipeline(rhi_t *rhi, rhi_pipeline_t pipeline);

rhi_result_t rhi_begin_frame(rhi_t *rhi);
rhi_result_t rhi_upload_buffer(rhi_t *rhi, const void *data, size_t size, rhi_buffer_t *out);
rhi_result_t rhi_begin_pass(rhi_t *rhi, const rhi_pass_desc_t *desc);
rhi_result_t rhi_set_pipeline(rhi_t *rhi, rhi_pipeline_t pipeline);
rhi_result_t rhi_push_constants(rhi_t *rhi, const void *data, uint32_t size);
rhi_result_t rhi_draw(rhi_t *rhi, uint32_t vertex_count, uint32_t first_vertex);
rhi_result_t rhi_end_pass(rhi_t *rhi);
rhi_result_t rhi_end_frame(rhi_t *rhi);

#endif

/* Define RHI_IMPLEMENTATION in one TU to build the backend-neutral dispatcher. */
#if defined(RHI_IMPLEMENTATION) && !defined(HUE_RHI_IMPLEMENTED)
#define HUE_RHI_IMPLEMENTED

#include <stdlib.h>

enum rhi_record_state {
    RHI_STATE_IDLE,
    RHI_STATE_FRAME,
    RHI_STATE_PASS
};

struct rhi {
    const rhi_backend_t *backend;
    void *state;
    enum rhi_record_state recording;
    uint32_t pipeline_bound;
    uint32_t target_active;
    rhi_stats_t stats;
};

const char *rhi_result_string(rhi_result_t result)
{
    switch (result) {
    case RHI_OK: return "success";
    case RHI_SKIP: return "surface unavailable";
    case RHI_ERROR_INVALID_ARGUMENT: return "invalid argument";
    case RHI_ERROR_INVALID_STATE: return "invalid call order";
    case RHI_ERROR_UNSUPPORTED: return "unsupported configuration";
    case RHI_ERROR_OUT_OF_MEMORY: return "out of memory";
    case RHI_ERROR_LIMIT: return "capacity exceeded";
    case RHI_ERROR_BACKEND: return "backend error";
    case RHI_ERROR_INVALID_HANDLE: return "invalid resource handle";
    default: return "unknown RHI result";
    }
}

rhi_result_t rhi_init(const rhi_device_desc_t *desc, rhi_t **out)
{
    const rhi_backend_t *backend;
    rhi_t *rhi;
    rhi_result_t result;

    if (!out) return RHI_ERROR_INVALID_ARGUMENT;
    *out = NULL;
    if (!desc || !desc->backend) return RHI_ERROR_INVALID_ARGUMENT;
    backend = desc->backend;
    if (backend->abi_version != RHI_BACKEND_ABI_VERSION &&
        backend->abi_version != RHI_BACKEND_LEGACY_EXT_ABI_VERSION &&
        backend->abi_version != RHI_BACKEND_TEXTURE_CHAIN_ABI_VERSION &&
        backend->abi_version != RHI_BACKEND_INDEXED_ABI_VERSION &&
        backend->abi_version != RHI_BACKEND_EXT_ABI_VERSION &&
        backend->abi_version != RHI_BACKEND_BUFFER_UPDATE_ABI_VERSION &&
        backend->abi_version != RHI_BACKEND_TARGET_FORMAT_ABI_VERSION &&
        backend->abi_version != RHI_BACKEND_FILE_RELOAD_ABI_VERSION &&
        backend->abi_version != RHI_BACKEND_CACHE_IDENTITY_ABI_VERSION &&
        backend->abi_version != RHI_BACKEND_RESIDENT_COMPUTE_ABI_VERSION &&
        backend->abi_version != RHI_BACKEND_COMPACTED_DRAW_ABI_VERSION) return RHI_ERROR_UNSUPPORTED;
    if (!backend->init || !backend->shutdown || !backend->is_bindless ||
        !backend->create_buffer || !backend->create_texture ||
        !backend->create_sampler || !backend->create_pipeline ||
        !backend->destroy_buffer || !backend->destroy_texture ||
        !backend->destroy_sampler || !backend->destroy_pipeline ||
        !backend->upload_buffer || !backend->begin_frame ||
        !backend->begin_pass || !backend->set_pipeline ||
        !backend->push_constants || !backend->draw ||
        !backend->end_pass || !backend->end_frame)
        return RHI_ERROR_INVALID_ARGUMENT;

    rhi = calloc(1, sizeof *rhi);
    if (!rhi) return RHI_ERROR_OUT_OF_MEMORY;
    rhi->backend = backend;
    result = backend->init(desc, &rhi->state);
    if (result != RHI_OK) {
        free(rhi);
        return result;
    }
    *out = rhi;
    return RHI_OK;
}

void rhi_shutdown(rhi_t *rhi)
{
    if (rhi) {
        rhi->backend->shutdown(rhi->state);
        free(rhi);
    }
}

uint32_t rhi_is_bindless(const rhi_t *rhi)
{
    return rhi ? rhi->backend->is_bindless(rhi->state) : 0;
}
const void *rhi_backend_state_if(const rhi_t *rhi,const rhi_backend_t *backend)
{
    return rhi && backend && rhi->backend == backend ? rhi->state : NULL;
}

rhi_result_t rhi_create_buffer(rhi_t *rhi, const rhi_buffer_desc_t *desc, rhi_buffer_t *out)
{
    if (out) *out = 0;
    if (!rhi || !desc || !desc->size || !out) return RHI_ERROR_INVALID_ARGUMENT;
    if (rhi->recording != RHI_STATE_IDLE) return RHI_ERROR_INVALID_STATE;
    return rhi->backend->create_buffer(rhi->state, desc, out);
}

rhi_result_t rhi_create_texture(rhi_t *rhi, const rhi_texture_desc_t *desc, rhi_texture_t *out)
{
    if (out) *out = 0;
    if (!rhi || !desc || !desc->rgba8 || !desc->width || !desc->height || !out)
        return RHI_ERROR_INVALID_ARGUMENT;
    if (rhi->recording != RHI_STATE_IDLE) return RHI_ERROR_INVALID_STATE;
    return rhi->backend->create_texture(rhi->state, desc, out);
}

rhi_result_t rhi_create_sampler(rhi_t *rhi, const rhi_sampler_desc_t *desc, rhi_sampler_t *out)
{
    if (out) *out = 0;
    if (!rhi || !desc || !out || desc->filter > RHI_FILTER_LINEAR ||
        desc->address > RHI_ADDRESS_CLAMP) return RHI_ERROR_INVALID_ARGUMENT;
    if (rhi->recording != RHI_STATE_IDLE) return RHI_ERROR_INVALID_STATE;
    return rhi->backend->create_sampler(rhi->state, desc, out);
}

static rhi_result_t rhi_merge_reflection(rhi_auto_bind_t *entries, uint32_t *count,
                                        const rhi_auto_bind_t *source, uint32_t source_count,
                                        uint32_t push_size)
{
    uint32_t i;
    if (source_count > RHI_MAX_AUTO_BIND) return RHI_ERROR_LIMIT;
    if (source_count && (!source || push_size < sizeof(uint32_t)))
        return RHI_ERROR_INVALID_ARGUMENT;
    for (i = 0; i < source_count; ++i) {
        const rhi_auto_bind_t *entry = &source[i];
        uint32_t j;
        if (entry->resource_type > RHI_RESOURCE_SAMPLER ||
            entry->push_offset % sizeof(uint32_t) ||
            entry->push_offset > push_size - sizeof(uint32_t))
            return RHI_ERROR_INVALID_ARGUMENT;
        for (j = 0; j < *count; ++j) {
            if (entries[j].slot != entry->slot) continue;
            if (entries[j].resource_type != entry->resource_type ||
                entries[j].push_offset != entry->push_offset)
                return RHI_ERROR_INVALID_ARGUMENT;
            break;
        }
        if (j == *count) {
            if (*count == RHI_MAX_AUTO_BIND) return RHI_ERROR_LIMIT;
            entries[(*count)++] = *entry;
        }
    }
    return RHI_OK;
}

static rhi_result_t rhi_build_pipeline(rhi_t *rhi, const rhi_pipeline_desc_t *desc,
                                       rhi_pipeline_t *out, uint32_t mesh, const rhi_raster_state_t *raster, uint32_t target_format)
{
    rhi_pipeline_desc_t merged;
    rhi_auto_bind_t entries[RHI_MAX_AUTO_BIND];
    uint32_t count = 0;
    rhi_result_t result;

    if (out) *out = 0;
    if (!rhi || !desc || !out || desc->push_size > RHI_MAX_PUSH_CONSTANTS ||
        desc->push_size % sizeof(uint32_t)) return RHI_ERROR_INVALID_ARGUMENT;
    if (rhi->recording != RHI_STATE_IDLE) return RHI_ERROR_INVALID_STATE;

    result = rhi_merge_reflection(entries, &count, desc->auto_bind,
                                  desc->auto_bind_count, desc->push_size);
    if (result != RHI_OK) return result;
    result = rhi_merge_reflection(entries, &count, desc->vertex.auto_bind,
                                  desc->vertex.auto_bind_count, desc->push_size);
    if (result != RHI_OK) return result;
    result = rhi_merge_reflection(entries, &count, desc->fragment.auto_bind,
                                  desc->fragment.auto_bind_count, desc->push_size);
    if (result != RHI_OK) return result;

    merged = *desc;
    merged.auto_bind = count ? entries : NULL;
    merged.auto_bind_count = count;
    merged.vertex.auto_bind = NULL;
    merged.vertex.auto_bind_count = 0;
    merged.fragment.auto_bind = NULL;
    merged.fragment.auto_bind_count = 0;
    if (raster) {
        const rhi_backend_ext_t *ext = rhi_extensions(rhi);
        if(target_format!=UINT32_MAX){
            if(!ext||rhi->backend->abi_version<RHI_BACKEND_TARGET_FORMAT_ABI_VERSION||
               !ext->create_target_raster_pipeline)return RHI_ERROR_UNSUPPORTED;
            if(target_format==RHI_TARGET_FORMAT_R8_UNORM &&
               !(rhi_target_capabilities(rhi)&RHI_TARGET_CAP_R8_COLOR_ONLY))return RHI_ERROR_UNSUPPORTED;
            if(target_format==RHI_TARGET_FORMAT_DEPTH_ONLY_D32 &&
               !(rhi_target_capabilities(rhi)&RHI_TARGET_CAP_DEPTH_ONLY_D32))return RHI_ERROR_UNSUPPORTED;
            return ext->create_target_raster_pipeline(rhi->state,&merged,raster,target_format,out);
        }
        if (!ext || rhi->backend->abi_version < RHI_BACKEND_EXT_ABI_VERSION ||
            !ext->create_raster_pipeline) return RHI_ERROR_UNSUPPORTED;
        return ext->create_raster_pipeline(rhi->state, &merged, raster, out);
    }
    if (mesh) return rhi_extensions(rhi)->mesh_create(rhi->state, &merged, out);
    return rhi->backend->create_pipeline(rhi->state, &merged, out);
}

rhi_result_t rhi_create_pipeline(rhi_t *rhi, const rhi_pipeline_desc_t *desc, rhi_pipeline_t *out)
{
    return rhi_build_pipeline(rhi, desc, out, 0, NULL, UINT32_MAX);
}

rhi_result_t rhi_create_raster_pipeline(rhi_t *rhi, const rhi_pipeline_desc_t *desc,
                                       const rhi_raster_state_t *state, rhi_pipeline_t *out)
{
    if (out) *out = 0;
    if (!state || state->depth_compare > RHI_DEPTH_ALWAYS || state->depth_write > 1 ||
        (state->depth_compare == RHI_DEPTH_OFF && state->depth_write) ||
        state->blend_mode > RHI_BLEND_ADDITIVE || state->cull_mode > RHI_CULL_FRONT ||
        state->front_face > RHI_FRONT_CW) return RHI_ERROR_INVALID_ARGUMENT;
    return rhi_build_pipeline(rhi, desc, out, 0, state, UINT32_MAX);
}

rhi_result_t rhi_create_target_raster_pipeline(rhi_t *rhi,const rhi_pipeline_desc_t *desc,
                                               const rhi_raster_state_t *state,uint32_t format,rhi_pipeline_t *out)
{
    if(out)*out=0;
    if(!state||state->depth_compare>RHI_DEPTH_ALWAYS||state->depth_write>1||
       (state->depth_compare==RHI_DEPTH_OFF&&state->depth_write)||state->blend_mode>RHI_BLEND_ADDITIVE||
       state->cull_mode>RHI_CULL_FRONT||state->front_face>RHI_FRONT_CW||
       format>RHI_TARGET_FORMAT_DEPTH_ONLY_D32 ||
       (format==RHI_TARGET_FORMAT_R8_UNORM &&
        (state->depth_compare!=RHI_DEPTH_OFF || state->depth_write)) ||
       (format==RHI_TARGET_FORMAT_DEPTH_ONLY_D32 &&
        (state->depth_compare==RHI_DEPTH_OFF || state->blend_mode!=RHI_BLEND_OPAQUE)))
        return RHI_ERROR_INVALID_ARGUMENT;
    if(format==RHI_TARGET_FORMAT_DEPTH_ONLY_D32){
        /* At least one actual complete stage pair is mandatory. The selected
         * provider still validates its particular native stage pair. */
        if(!desc||!(
            (desc->vertex.bindless_spirv&&desc->vertex.bindless_size&&
             desc->fragment.bindless_spirv&&desc->fragment.bindless_size) ||
            (desc->vertex.fallback_spirv&&desc->vertex.fallback_size&&
             desc->fragment.fallback_spirv&&desc->fragment.fallback_size) ||
            (desc->vertex.backend_data&&desc->vertex.backend_data_size&&
             desc->fragment.backend_data&&desc->fragment.backend_data_size)))
            return RHI_ERROR_INVALID_ARGUMENT;
    }
    return rhi_build_pipeline(rhi,desc,out,0,state,format);
}

rhi_result_t rhi_destroy_buffer(rhi_t *rhi, rhi_buffer_t buffer)
{
    if (!rhi) return RHI_ERROR_INVALID_ARGUMENT;
    if (rhi->recording != RHI_STATE_IDLE) return RHI_ERROR_INVALID_STATE;
    return rhi->backend->destroy_buffer(rhi->state, buffer);
}

rhi_result_t rhi_destroy_texture(rhi_t *rhi, rhi_texture_t texture)
{
    if (!rhi) return RHI_ERROR_INVALID_ARGUMENT;
    if (rhi->recording != RHI_STATE_IDLE) return RHI_ERROR_INVALID_STATE;
    return rhi->backend->destroy_texture(rhi->state, texture);
}

rhi_result_t rhi_destroy_sampler(rhi_t *rhi, rhi_sampler_t sampler)
{
    if (!rhi) return RHI_ERROR_INVALID_ARGUMENT;
    if (rhi->recording != RHI_STATE_IDLE) return RHI_ERROR_INVALID_STATE;
    return rhi->backend->destroy_sampler(rhi->state, sampler);
}

rhi_result_t rhi_destroy_pipeline(rhi_t *rhi, rhi_pipeline_t pipeline)
{
    if (!rhi) return RHI_ERROR_INVALID_ARGUMENT;
    if (rhi->recording != RHI_STATE_IDLE) return RHI_ERROR_INVALID_STATE;
    return rhi->backend->destroy_pipeline(rhi->state, pipeline);
}

rhi_result_t rhi_begin_frame(rhi_t *rhi)
{
    rhi_result_t result;
    if (!rhi) return RHI_ERROR_INVALID_ARGUMENT;
    if (rhi->recording != RHI_STATE_IDLE) return RHI_ERROR_INVALID_STATE;
    result = rhi->backend->begin_frame(rhi->state);
    if (result == RHI_OK) {
        rhi->recording = RHI_STATE_FRAME;
        rhi->stats = (rhi_stats_t){0};
    }
    return result;
}

rhi_result_t rhi_upload_buffer(rhi_t *rhi, const void *data, size_t size, rhi_buffer_t *out)
{
    if (out) *out = 0;
    if (!rhi || !data || !size || !out) return RHI_ERROR_INVALID_ARGUMENT;
    if (rhi->recording == RHI_STATE_IDLE) return RHI_ERROR_INVALID_STATE;
    {
        rhi_result_t result = rhi->backend->upload_buffer(rhi->state, data, size, out);
        if (result == RHI_OK) {
            rhi->stats.uploaded_bytes += size;
            ++rhi->stats.uploads;
        } else if (result == RHI_ERROR_LIMIT) ++rhi->stats.limit_hits;
        return result;
    }
}

rhi_result_t rhi_begin_pass(rhi_t *rhi, const rhi_pass_desc_t *desc)
{
    rhi_result_t result;
    if (!rhi || !desc) return RHI_ERROR_INVALID_ARGUMENT;
    if (rhi->recording != RHI_STATE_FRAME) return RHI_ERROR_INVALID_STATE;
    result = rhi->backend->begin_pass(rhi->state, desc);
    if (result == RHI_OK) {
        rhi->recording = RHI_STATE_PASS;
        rhi->pipeline_bound = 0;
    }
    return result;
}

rhi_result_t rhi_set_pipeline(rhi_t *rhi, rhi_pipeline_t pipeline)
{
    rhi_result_t result;
    if (!rhi) return RHI_ERROR_INVALID_ARGUMENT;
    if (rhi->recording != RHI_STATE_PASS) return RHI_ERROR_INVALID_STATE;
    result = rhi->backend->set_pipeline(rhi->state, pipeline);
    if (result == RHI_OK) {
        if (rhi->pipeline_bound != pipeline) ++rhi->stats.pipeline_switches;
        rhi->pipeline_bound = pipeline;
    }
    return result;
}

rhi_result_t rhi_push_constants(rhi_t *rhi, const void *data, uint32_t size)
{
    if (!rhi || (size && !data) || size > RHI_MAX_PUSH_CONSTANTS ||
        size % sizeof(uint32_t)) return RHI_ERROR_INVALID_ARGUMENT;
    if (rhi->recording != RHI_STATE_PASS || !rhi->pipeline_bound)
        return RHI_ERROR_INVALID_STATE;
    return rhi->backend->push_constants(rhi->state, data, size);
}

rhi_result_t rhi_draw(rhi_t *rhi, uint32_t vertex_count, uint32_t first_vertex)
{
    if (!rhi || !vertex_count) return RHI_ERROR_INVALID_ARGUMENT;
    if (rhi->recording != RHI_STATE_PASS || !rhi->pipeline_bound)
        return RHI_ERROR_INVALID_STATE;
    {
        rhi_result_t result = rhi->backend->draw(rhi->state, vertex_count, first_vertex);
        if (result == RHI_OK) {
            ++rhi->stats.draws;
            rhi->stats.triangles += vertex_count / 3u;
        } else if (result == RHI_ERROR_LIMIT) ++rhi->stats.limit_hits;
        return result;
    }
}

rhi_result_t rhi_end_pass(rhi_t *rhi)
{
    rhi_result_t result;
    if (!rhi) return RHI_ERROR_INVALID_ARGUMENT;
    if (rhi->recording != RHI_STATE_PASS || rhi->target_active) return RHI_ERROR_INVALID_STATE;
    result = rhi->backend->end_pass(rhi->state);
    if (result == RHI_OK) rhi->recording = RHI_STATE_FRAME;
    return result;
}

rhi_result_t rhi_end_frame(rhi_t *rhi)
{
    if (!rhi) return RHI_ERROR_INVALID_ARGUMENT;
    if (rhi->recording != RHI_STATE_FRAME) return RHI_ERROR_INVALID_STATE;
    rhi->recording = RHI_STATE_IDLE;
    return rhi->backend->end_frame(rhi->state);
}

#include "rhi_extensions.h"

#endif

#if !defined(HUE_RHI_TARGETS_H) || (defined(RHI_IMPLEMENTATION) && !defined(HUE_RHI_TARGETS_IMPLEMENTED))
#include "rhi_targets.h"
#endif
