#ifndef HUE_RHI_TARGETS_H
#define HUE_RHI_TARGETS_H

#ifndef HUE_RHI_H
#include "rhi.h"
#endif

#define RHI_TARGET_BACKEND_LEGACY_ABI_VERSION 1u
#define RHI_TARGET_BACKEND_ABI_VERSION 2u
#define RHI_TARGET_BACKEND_COLOR_ONLY_ABI_VERSION 3u
#define RHI_TARGET_BACKEND_ATTACHMENT_PASS_ABI_VERSION 4u
#define RHI_TARGET_MAX_READBACK_BYTES (256u * 1024u * 1024u)

typedef uint32_t rhi_target_t;

typedef struct rhi_target_desc {
    uint32_t width;
    uint32_t height;
    uint32_t sampled;
    uint32_t color_format;
} rhi_target_desc_t;

enum { RHI_ATTACHMENT_OMIT=0, RHI_ATTACHMENT_CLEAR=1, RHI_ATTACHMENT_LOAD=2 };
typedef struct rhi_target_pass_desc {
    uint32_t color_op, depth_op;
    float color_clear[4];
    float depth_clear;
} rhi_target_pass_desc_t;

typedef struct rhi_target_readback_desc {
    void *pixels;
    size_t size;
    uint32_t row_pitch;
} rhi_target_readback_desc_t;

/* Optional extension. rhi_backend_t remains ABI v1. The first field is an
 * ABI/version marker so a consumer can inspect this table before use. */
typedef struct rhi_target_backend {
    uint32_t abi_version;
    rhi_result_t (*create)(void *state, const rhi_target_desc_t *, rhi_target_t *, rhi_texture_t *);
    rhi_result_t (*destroy)(void *state, rhi_target_t);
    rhi_result_t (*begin)(void *state, rhi_target_t, const float clear_color[4]);
    rhi_result_t (*end)(void *state);
    rhi_result_t (*readback)(void *state, rhi_target_t, rhi_target_readback_desc_t *);
    rhi_texture_t (*texture)(const void *state, rhi_target_t);
    rhi_result_t (*create_with_depth)(void *, const rhi_target_desc_t *, rhi_target_t *, rhi_texture_t *, rhi_texture_t *);
    /* v3 only. Pure read-only queries; format returns UINT32_MAX for an
     * unknown target. R8 capability promises a complete color-only path,
     * including sampling, raster pipeline and native one-byte readback. */
    uint32_t (*capabilities)(const void *state);
    uint32_t (*color_format)(const void *state, rhi_target_t);
    /* v4 only. Validate actual attachment kinds, loaded contents and native
     * state before recording. On failure do not consume the open frame. */
    rhi_result_t (*begin_pass)(void *state, rhi_target_t, const rhi_target_pass_desc_t *);
} rhi_target_backend_t;

/* The core dispatcher exposes an extension table only when the backend has
 * one. These wrappers preserve the normal rhi_t lifetime and state checks. */
const rhi_target_backend_t *rhi_target_backend(const rhi_t *rhi);
/* Unknown (including legacy providers) returns UINT32_MAX. */
uint32_t rhi_target_color_format(const rhi_t *rhi, rhi_target_t target);
rhi_result_t rhi_create_target(rhi_t *rhi, const rhi_target_desc_t *desc,
                               rhi_target_t *out_target, rhi_texture_t *out_texture);
rhi_result_t rhi_create_target_with_depth(rhi_t *, const rhi_target_desc_t *, rhi_target_t *, rhi_texture_t *, rhi_texture_t *);
rhi_result_t rhi_destroy_target(rhi_t *rhi, rhi_target_t target);
rhi_result_t rhi_begin_target(rhi_t *rhi, rhi_target_t target, const float clear_color[4]);
rhi_result_t rhi_begin_target_pass(rhi_t *, rhi_target_t, const rhi_target_pass_desc_t *);
rhi_result_t rhi_end_target(rhi_t *rhi);
rhi_result_t rhi_target_readback(rhi_t *rhi, rhi_target_t target,
                                 rhi_target_readback_desc_t *desc);
rhi_texture_t rhi_target_texture(const rhi_t *rhi, rhi_target_t target);

#endif

#if defined(RHI_IMPLEMENTATION) && !defined(HUE_RHI_TARGETS_IMPLEMENTED)
#define HUE_RHI_TARGETS_IMPLEMENTED

static const rhi_target_backend_t *rhi_target_backend_checked(const rhi_t *rhi)
{
    const rhi_backend_ext_t *extension;
    const rhi_target_backend_t *targets;
    if (!rhi) return NULL;
    extension = rhi_extensions(rhi);
    targets = extension ? extension->targets : NULL;
    if (!targets || (targets->abi_version != RHI_TARGET_BACKEND_LEGACY_ABI_VERSION &&
                     targets->abi_version != RHI_TARGET_BACKEND_ABI_VERSION &&
                     targets->abi_version != RHI_TARGET_BACKEND_COLOR_ONLY_ABI_VERSION &&
                     targets->abi_version != RHI_TARGET_BACKEND_ATTACHMENT_PASS_ABI_VERSION) ||
        !targets->create || !targets->destroy || !targets->begin || !targets->end ||
        !targets->texture)
        return NULL;
    return targets;
}

const rhi_target_backend_t *rhi_target_backend(const rhi_t *rhi)
{
    return rhi_target_backend_checked(rhi);
}

uint32_t rhi_target_capabilities(const rhi_t *rhi)
{
    const rhi_target_backend_t *targets = rhi_target_backend_checked(rhi);
    const rhi_backend_ext_t *ext;
    if (!targets || targets->abi_version < RHI_TARGET_BACKEND_COLOR_ONLY_ABI_VERSION ||
        !targets->capabilities || !targets->color_format || !targets->readback ||
        rhi->backend->abi_version < RHI_BACKEND_TARGET_FORMAT_ABI_VERSION)
        return 0;
    ext = rhi_extensions(rhi);
    if (!ext || !ext->create_target_raster_pipeline) return 0;
    uint32_t supported = RHI_TARGET_CAP_R8_COLOR_ONLY;
    if (targets->abi_version == RHI_TARGET_BACKEND_ATTACHMENT_PASS_ABI_VERSION &&
        targets->begin_pass) {
        supported |= RHI_TARGET_CAP_LOAD_PRESERVE;
        if (targets->create_with_depth) supported |= RHI_TARGET_CAP_DEPTH_ONLY_D32;
    }
    return targets->capabilities(rhi->state) & supported;
}

uint32_t rhi_target_color_format(const rhi_t *rhi, rhi_target_t target)
{
    const rhi_target_backend_t *targets = rhi_target_backend_checked(rhi);
    if (!targets || targets->abi_version < RHI_TARGET_BACKEND_COLOR_ONLY_ABI_VERSION ||
        !targets->color_format || !target) return UINT32_MAX;
    return targets->color_format(rhi->state, target);
}

rhi_result_t rhi_create_target(rhi_t *rhi, const rhi_target_desc_t *desc,
                               rhi_target_t *out_target, rhi_texture_t *out_texture)
{
    const rhi_target_backend_t *targets = rhi_target_backend_checked(rhi);
    if (out_target) *out_target = 0;
    if (out_texture) *out_texture = 0;
    if (!rhi) return RHI_ERROR_INVALID_ARGUMENT;
    if (!targets) return RHI_ERROR_UNSUPPORTED;
    if (rhi->recording != RHI_STATE_IDLE) return RHI_ERROR_INVALID_STATE;
    if (!desc || !out_target || !out_texture || !desc->width || !desc->height)
        return RHI_ERROR_INVALID_ARGUMENT;
    if(desc->color_format>RHI_TARGET_FORMAT_R8_UNORM)return RHI_ERROR_INVALID_ARGUMENT;
    if(desc->color_format==RHI_TARGET_FORMAT_R8_UNORM &&
       !(rhi_target_capabilities(rhi)&RHI_TARGET_CAP_R8_COLOR_ONLY))return RHI_ERROR_UNSUPPORTED;
    if(desc->color_format==RHI_TARGET_FORMAT_RGBA16_FLOAT&&
       rhi->backend->abi_version<RHI_BACKEND_TARGET_FORMAT_ABI_VERSION)return RHI_ERROR_UNSUPPORTED;
    const uint32_t bpp=desc->color_format==RHI_TARGET_FORMAT_R8_UNORM?1u:
        desc->color_format==RHI_TARGET_FORMAT_RGBA16_FLOAT?8u:4u;
    if (desc->width > UINT32_MAX / bpp || desc->height > UINT32_MAX / desc->width ||
        (size_t)desc->width * desc->height > RHI_TARGET_MAX_READBACK_BYTES / bpp)
        return RHI_ERROR_LIMIT;
    return targets->create(rhi->state, desc, out_target, out_texture);
}

rhi_result_t rhi_create_target_with_depth(rhi_t *rhi, const rhi_target_desc_t *desc,
                                          rhi_target_t *out_target, rhi_texture_t *out_color,
                                          rhi_texture_t *out_depth)
{
    const rhi_target_backend_t *targets = rhi_target_backend_checked(rhi);
    if (out_target) *out_target = 0;
    if (out_color) *out_color = 0;
    if (out_depth) *out_depth = 0;
    if (!rhi || !desc || !out_target || !out_color || !out_depth ||
        out_target == out_color || out_target == out_depth || out_color == out_depth ||
        !desc->width || !desc->height) return RHI_ERROR_INVALID_ARGUMENT;
    if (!targets || targets->abi_version < RHI_TARGET_BACKEND_ABI_VERSION ||
        !targets->create_with_depth) return RHI_ERROR_UNSUPPORTED;
    if (rhi->recording != RHI_STATE_IDLE) return RHI_ERROR_INVALID_STATE;
    if(desc->color_format>RHI_TARGET_FORMAT_RGBA16_FLOAT)return RHI_ERROR_INVALID_ARGUMENT;
    if(desc->color_format==RHI_TARGET_FORMAT_RGBA16_FLOAT&&
       rhi->backend->abi_version<RHI_BACKEND_TARGET_FORMAT_ABI_VERSION)return RHI_ERROR_UNSUPPORTED;
    const uint32_t bpp=desc->color_format==RHI_TARGET_FORMAT_RGBA16_FLOAT?8u:4u;
    if (desc->width > UINT32_MAX / bpp || desc->height > UINT32_MAX / desc->width ||
        (size_t)desc->width * desc->height > RHI_TARGET_MAX_READBACK_BYTES / bpp)
        return RHI_ERROR_LIMIT;
    return targets->create_with_depth(rhi->state, desc, out_target, out_color, out_depth);
}

rhi_result_t rhi_destroy_target(rhi_t *rhi, rhi_target_t target)
{
    const rhi_target_backend_t *targets = rhi_target_backend_checked(rhi);
    if (!rhi) return RHI_ERROR_INVALID_ARGUMENT;
    if (!targets) return RHI_ERROR_UNSUPPORTED;
    if (rhi->recording != RHI_STATE_IDLE) return RHI_ERROR_INVALID_STATE;
    if (!target) return RHI_ERROR_INVALID_ARGUMENT;
    return targets->destroy(rhi->state, target);
}

rhi_result_t rhi_begin_target(rhi_t *rhi, rhi_target_t target, const float clear_color[4])
{
    const rhi_target_backend_t *targets = rhi_target_backend_checked(rhi);
    rhi_result_t result;
    uint32_t i;
    if (!rhi) return RHI_ERROR_INVALID_ARGUMENT;
    if (!targets) return RHI_ERROR_UNSUPPORTED;
    if (!target || !clear_color) return RHI_ERROR_INVALID_ARGUMENT;
    if (rhi->recording != RHI_STATE_FRAME || rhi->target_active)
        return RHI_ERROR_INVALID_STATE;
    for (i = 0; i < 4; ++i) {
        if (!(clear_color[i] >= 0.0f && clear_color[i] <= 1.0f))
            return RHI_ERROR_INVALID_ARGUMENT;
    }
    result = targets->begin(rhi->state, target, clear_color);
    if (result == RHI_OK) {
        rhi->recording = RHI_STATE_PASS;
        rhi->target_active = 1;
        rhi->pipeline_bound = 0;
    }
    return result;
}

rhi_result_t rhi_begin_target_pass(rhi_t *rhi, rhi_target_t target,
                                   const rhi_target_pass_desc_t *desc)
{
    const rhi_target_backend_t *targets = rhi_target_backend_checked(rhi);
    uint32_t caps, format, need, i;
    rhi_result_t result;
    if (!rhi || !target || !desc) return RHI_ERROR_INVALID_ARGUMENT;
    if (!targets || targets->abi_version != RHI_TARGET_BACKEND_ATTACHMENT_PASS_ABI_VERSION ||
        !targets->begin_pass) return RHI_ERROR_UNSUPPORTED;
    if (rhi->recording != RHI_STATE_FRAME || rhi->target_active)
        return RHI_ERROR_INVALID_STATE;
    if (desc->color_op > RHI_ATTACHMENT_LOAD || desc->depth_op > RHI_ATTACHMENT_LOAD ||
        (desc->color_op == RHI_ATTACHMENT_OMIT && desc->depth_op == RHI_ATTACHMENT_OMIT))
        return RHI_ERROR_INVALID_ARGUMENT;
    if (desc->color_op == RHI_ATTACHMENT_CLEAR) {
        for (i=0;i<4;++i)
            if (!(desc->color_clear[i] >= 0.0f && desc->color_clear[i] <= 1.0f))
                return RHI_ERROR_INVALID_ARGUMENT;
    }
    if (desc->depth_op == RHI_ATTACHMENT_CLEAR &&
        !(desc->depth_clear >= 0.0f && desc->depth_clear <= 1.0f))
        return RHI_ERROR_INVALID_ARGUMENT;

    caps = rhi_target_capabilities(rhi);
    if (!(caps & (RHI_TARGET_CAP_DEPTH_ONLY_D32 | RHI_TARGET_CAP_LOAD_PRESERVE)))
        return RHI_ERROR_UNSUPPORTED;
    format = rhi_target_color_format(rhi, target);
    if (format == UINT32_MAX) return RHI_ERROR_INVALID_HANDLE;
    if (format == RHI_TARGET_FORMAT_R8_UNORM) {
        if (desc->depth_op != RHI_ATTACHMENT_OMIT) return RHI_ERROR_INVALID_ARGUMENT;
        need = RHI_TARGET_CAP_R8_COLOR_ONLY | RHI_TARGET_CAP_LOAD_PRESERVE;
    } else if (format <= RHI_TARGET_FORMAT_RGBA16_FLOAT) {
        /* Advanced RGBA passes require the sampled D32 target protocol.
         * The provider validates the specific depth allocation/producer. */
        if (desc->depth_op == RHI_ATTACHMENT_OMIT) return RHI_ERROR_INVALID_ARGUMENT;
        need = RHI_TARGET_CAP_DEPTH_ONLY_D32;
        if (desc->color_op != RHI_ATTACHMENT_OMIT || desc->depth_op == RHI_ATTACHMENT_LOAD)
            need |= RHI_TARGET_CAP_LOAD_PRESERVE;
    } else return RHI_ERROR_UNSUPPORTED;
    if ((caps & need) != need) return RHI_ERROR_UNSUPPORTED;
    result = targets->begin_pass(rhi->state, target, desc);
    if (result == RHI_OK) {
        rhi->recording = RHI_STATE_PASS;
        rhi->target_active = 1;
        rhi->pipeline_bound = 0;
    }
    return result;
}

rhi_result_t rhi_end_target(rhi_t *rhi)
{
    const rhi_target_backend_t *targets = rhi_target_backend_checked(rhi);
    rhi_result_t result;
    if (!rhi) return RHI_ERROR_INVALID_ARGUMENT;
    if (!targets) return RHI_ERROR_UNSUPPORTED;
    if (rhi->recording != RHI_STATE_PASS || !rhi->target_active)
        return RHI_ERROR_INVALID_STATE;
    result = targets->end(rhi->state);
    if (result == RHI_OK) {
        rhi->recording = RHI_STATE_FRAME;
        rhi->target_active = 0;
        rhi->pipeline_bound = 0;
    }
    return result;
}

rhi_result_t rhi_target_readback(rhi_t *rhi, rhi_target_t target,
                                 rhi_target_readback_desc_t *desc)
{
    const rhi_target_backend_t *targets = rhi_target_backend_checked(rhi);
    if (!rhi) return RHI_ERROR_INVALID_ARGUMENT;
    if (!targets) return RHI_ERROR_UNSUPPORTED;
    if (!targets->readback) return RHI_ERROR_UNSUPPORTED;
    if (rhi->recording != RHI_STATE_IDLE) return RHI_ERROR_INVALID_STATE;
    if (!target || !desc || !desc->pixels || !desc->size)
        return RHI_ERROR_INVALID_ARGUMENT;
    if (desc->size > RHI_TARGET_MAX_READBACK_BYTES)
        return RHI_ERROR_LIMIT;
    if (!desc->row_pitch) return RHI_ERROR_INVALID_ARGUMENT;
    if (desc->row_pitch < 4u || (desc->row_pitch % 4u) != 0u) {
        /* Preserve the legacy rejection on old providers and non-R8 targets.
         * Providers remain responsible for the actual width/height/pitch bounds. */
        if (!(rhi_target_capabilities(rhi) & RHI_TARGET_CAP_R8_COLOR_ONLY) ||
            targets->color_format(rhi->state, target) != RHI_TARGET_FORMAT_R8_UNORM)
            return RHI_ERROR_INVALID_ARGUMENT;
    }
    return targets->readback(rhi->state, target, desc);
}

rhi_texture_t rhi_target_texture(const rhi_t *rhi, rhi_target_t target)
{
    const rhi_target_backend_t *targets = rhi_target_backend_checked(rhi);
    if (!targets || !target) return 0;
    return targets->texture(rhi->state, target);
}

#endif

