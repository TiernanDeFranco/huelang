/* From the checkout root:
 *   cc -std=c99 -pedantic-errors -Wall -Wextra -Werror tests/native/render_reload.c \
 *      std/src/render/native/hue_reload.c -o target/render_reload_test
 *   ./target/render_reload_test target/render_reload_test.hsp
 */
#ifdef NDEBUG
#error "This test requires assertions enabled."
#endif
#include "../../std/src/render/native/hue_bridge.c"

#include <assert.h>
#include <stdio.h>

int32_t hue_render_reload_pipeline(void *, const char *, uint64_t,
                                   const struct PipelineState *, uint32_t *);

typedef struct reload_probe {
    uint32_t live;
    uint32_t rejected_destroy;
    uint32_t next;
    uint32_t creates;
    uint32_t mesh_creates;
    rhi_result_t create_result;
} reload_probe_t;

static int blob(const uint32_t *words, size_t bytes, uint32_t generator)
{
    return words && bytes == 24u && words[0] == UINT32_C(0x07230203) &&
           words[2] == generator && words[5] == UINT32_C(0x00010000);
}

static rhi_result_t create(void *state, const rhi_pipeline_desc_t *desc,
                           rhi_pipeline_t *out, int mesh)
{
    reload_probe_t *probe = state;
    assert(desc->push_size == 4 && desc->auto_bind_count == 1 &&
           desc->auto_bind[0].push_offset == 0 && desc->auto_bind[0].slot == 3 &&
           desc->auto_bind[0].resource_type == RHI_RESOURCE_TEXTURE);
    assert(desc->alpha_blend == 1 && desc->depth_test == 1);
    assert(blob(desc->vertex.bindless_spirv, desc->vertex.bindless_size, mesh ? 104u : 100u));
    assert(blob(desc->vertex.fallback_spirv, desc->vertex.fallback_size, mesh ? 105u : 102u));
    assert(blob(desc->fragment.bindless_spirv, desc->fragment.bindless_size, 101u));
    assert(blob(desc->fragment.fallback_spirv, desc->fragment.fallback_size, 103u));
    ++probe->creates;
    probe->mesh_creates += (uint32_t)mesh;
    if (probe->create_result != RHI_OK) return probe->create_result;
    assert(probe->next < 32);
    *out = probe->next++;
    probe->live |= UINT32_C(1) << *out;
    return RHI_OK;
}

static rhi_result_t create_graphics(void *state, const rhi_pipeline_desc_t *desc,
                                    rhi_pipeline_t *out)
{
    return create(state, desc, out, 0);
}

static rhi_result_t create_mesh(void *state, const rhi_pipeline_desc_t *desc,
                                rhi_pipeline_t *out)
{
    return create(state, desc, out, 1);
}

static uint32_t pipeline_live(void *state, uint32_t handle)
{
    const reload_probe_t *probe = state;
    return handle < 32 && (probe->live & (UINT32_C(1) << handle));
}

static rhi_result_t destroy_pipeline(void *state, rhi_pipeline_t handle)
{
    reload_probe_t *probe = state;
    assert(pipeline_live(state, handle));
    if (handle == probe->rejected_destroy) return RHI_ERROR_BACKEND;
    probe->live &= ~(UINT32_C(1) << handle);
    return RHI_OK;
}

static rhi_result_t unused_draw_mesh(void *state, uint32_t groups, uint32_t vertices)
{
    (void)state;
    (void)groups;
    (void)vertices;
    return RHI_ERROR_UNSUPPORTED;
}

static size_t fixture(uint32_t *words, int mesh)
{
    const uint32_t header[] = {
        UINT32_C(0x31505348), UINT32_C(0x76543210), UINT32_C(0xfedcba98),
        4, 1, 0, 6, 6, 6, 6, mesh ? 6u : 0u, mesh ? 6u : 0u,
        0, 3, RHI_RESOURCE_TEXTURE
    };
    size_t i;
    memcpy(words, header, sizeof header);
    for (i = 0; i < (mesh ? 6u : 4u); ++i) {
        const uint32_t module[] = {UINT32_C(0x07230203), UINT32_C(0x00010000),
                                   100u + (uint32_t)i, 1, 0, UINT32_C(0x00010000)};
        memcpy(words + 15 + i * 6u, module, sizeof module);
    }
    return 15 + i * 6u;
}

static void write_words(const char *path, const uint32_t *words, size_t count)
{
    FILE *file = fopen(path, "wb");
    size_t i;
    assert(file);
    for (i = 0; i < count; ++i) {
        const unsigned char bytes[] = {
            (unsigned char)words[i], (unsigned char)(words[i] >> 8),
            (unsigned char)(words[i] >> 16), (unsigned char)(words[i] >> 24)
        };
        assert(fwrite(bytes, 1, sizeof bytes, file) == sizeof bytes);
    }
    assert(fclose(file) == 0);
}

int main(int argc, char **argv)
{
    const uint64_t id = UINT64_C(0xfedcba9876543210);
    const struct PipelineState state = {1, 1};
    const rhi_backend_ext_t operations = {
        .core = {
            .abi_version = RHI_BACKEND_EXT_ABI_VERSION,
            .create_pipeline = create_graphics,
            .destroy_pipeline = destroy_pipeline
        },
        .mesh_create = create_mesh,
        .mesh_draw = unused_draw_mesh,
        .pipeline_live = pipeline_live
    };
    reload_probe_t probe = {.live = 1u << 7, .next = 8};
    rhi_t rhi = {.backend = &operations.core, .state = &probe};
    uint32_t words[52] = {0};
    uint32_t current = 7;
    size_t count;
    const char *path;
    assert(argc == 2);
    path = argv[1];
    assert(fopen(path, "rb") == NULL);
    rhi.recording = RHI_STATE_FRAME;
    assert(hue_render_reload_pipeline(&rhi, path, id, &state, &current) == RHI_ERROR_INVALID_STATE);
    rhi.recording = RHI_STATE_IDLE;
    assert(hue_render_reload_pipeline(&rhi, path, id, &state, &current) == RHI_ERROR_BACKEND);

    count = fixture(words, 0);
    write_words(path, words, count);
    assert(hue_render_reload_pipeline(&rhi, path, id ^ 1u, &state, &current) == RHI_ERROR_INVALID_ARGUMENT);
    assert(current == 7 && probe.creates == 0);
    /* New depth-only artifacts cannot enter the old color reload path, even
     * if their layout ID and remaining bytes match an existing color program.
     * This reload ABI is Vulkan HSP1 only, not a D3D native file loader. */
    words[0]=UINT32_C(0x31445348); /* HSD1 */
    write_words(path,words,count);
    assert(hue_render_reload_pipeline(&rhi,path,id,&state,&current)==RHI_ERROR_INVALID_ARGUMENT);
    words[0]=UINT32_C(0x31444448); /* HDD1 */
    write_words(path,words,count);
    assert(hue_render_reload_pipeline(&rhi,path,id,&state,&current)==RHI_ERROR_INVALID_ARGUMENT);
    assert(current==7&&probe.creates==0&&probe.live==(1u<<7));
    count=fixture(words,0);
    write_words(path,words,count);
    assert(hue_render_reload_pipeline(&rhi, path, id, &state, &current) == RHI_OK);
    assert(current == 8 && probe.live == (1u << 8) && probe.creates == 1 && probe.mesh_creates == 0);

    write_words(path, words, count + 1u);
    assert(hue_render_reload_pipeline(&rhi, path, id, &state, &current) == RHI_ERROR_INVALID_ARGUMENT);
    write_words(path, words, count - 1u);
    assert(hue_render_reload_pipeline(&rhi, path, id, &state, &current) == RHI_ERROR_INVALID_ARGUMENT);
    words[6] = 16u * 1024u * 1024u / 4u;
    write_words(path, words, count);
    assert(hue_render_reload_pipeline(&rhi, path, id, &state, &current) == RHI_ERROR_LIMIT);
    count = fixture(words, 0);
    words[9] = 0;
    write_words(path, words, count);
    assert(hue_render_reload_pipeline(&rhi, path, id, &state, &current) == RHI_ERROR_INVALID_ARGUMENT);
    count = fixture(words, 0);
    words[13] = 256;
    write_words(path, words, count);
    assert(hue_render_reload_pipeline(&rhi, path, id, &state, &current) == RHI_ERROR_INVALID_ARGUMENT);
    count = fixture(words, 0);
    words[15] = 0;
    write_words(path, words, count);
    assert(hue_render_reload_pipeline(&rhi, path, id, &state, &current) == RHI_ERROR_INVALID_ARGUMENT);
    count = fixture(words, 0);
    words[20] = UINT32_C(0x00020000);
    write_words(path, words, count);
    assert(hue_render_reload_pipeline(&rhi, path, id, &state, &current) == RHI_ERROR_INVALID_ARGUMENT);
    count = fixture(words, 1);
    words[11] = 0;
    write_words(path, words, count);
    assert(hue_render_reload_pipeline(&rhi, path, id, &state, &current) == RHI_ERROR_INVALID_ARGUMENT);
    assert(current == 8 && probe.creates == 1);

    count = fixture(words, 1);
    write_words(path, words, count);
    assert(hue_render_reload_pipeline(&rhi, path, id, &state, &current) == RHI_OK);
    assert(current == 9 && probe.live == (1u << 9) && probe.creates == 2 && probe.mesh_creates == 1);
    probe.rejected_destroy = 9;
    assert(hue_render_reload_pipeline(&rhi, path, id, &state, &current) == RHI_ERROR_BACKEND);
    assert(current == 9 && probe.live == (1u << 9) && probe.creates == 3 && probe.mesh_creates == 2);
    probe.create_result = RHI_ERROR_UNSUPPORTED;
    assert(hue_render_reload_pipeline(&rhi, path, id, &state, &current) == RHI_ERROR_UNSUPPORTED);
    assert(current == 9 && probe.live == (1u << 9) && probe.creates == 5 && probe.mesh_creates == 3);
    assert(remove(path) == 0);
    puts("Pipeline reload validation and swap ownership passed.");
    return 0;
}
