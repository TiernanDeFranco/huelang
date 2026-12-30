extern "C" {
#include "rhi.h"
#include "rhi_targets.h"
}

#include <cstdint>
#include <cstdio>
#include <cstring>
#include <fstream>
#include <vector>

static std::vector<char> load(const char *p) { std::ifstream f(p, std::ios::binary); return {std::istreambuf_iterator<char>(f), {}}; }
static unsigned validation_errors = 0;
static void log_message(void *, const char *m) { std::fprintf(stderr, "%s\n", m); if (std::strstr(m, "validation ERROR")) ++validation_errors; }
#define CHECK(e) do { const rhi_result_t rc = (e); if (rc != RHI_OK) { std::fprintf(stderr, "%s -> %s (%d)\n", #e, rhi_result_string(rc), rc); return 1; } } while (0)
static uint32_t bits(float f) { uint32_t n; std::memcpy(&n, &f, sizeof n); return n; }
struct Stats { uint64_t nonblack = 0, green = 0, xsum = 0, ysum = 0; };
static Stats inspect(const std::vector<unsigned char> &p, uint32_t w, uint32_t h) {
    Stats s{};
    for (uint32_t y = 0; y < h; ++y) for (uint32_t x = 0; x < w; ++x) {
        const size_t i = (static_cast<size_t>(y) * w + x) * 4u;
        const unsigned r = p[i], g = p[i + 1], b = p[i + 2];
        if (r || g || b) { ++s.nonblack; s.xsum += x; s.ysum += y; }
        if (g >= 180 && r < 32 && b < 32) ++s.green;
    }
    return s;
}

int main(int argc, char **argv) {
    if (argc < 5) { std::fprintf(stderr, "usage: dynamic_geometry_gpu mesh_vs.dxil mesh_ps.dxil present_vs.dxil present_ps.dxil [--debug]\n"); return 2; }
    const auto mesh_vs = load(argv[1]), mesh_ps = load(argv[2]), present_vs = load(argv[3]), present_ps = load(argv[4]);
    if (mesh_vs.empty() || mesh_ps.empty() || present_vs.empty() || present_ps.empty()) { std::fprintf(stderr, "missing DXIL input\n"); return 2; }
    rhi_device_desc_t d{}; d.backend = rhi_d3d12_backend(); d.log = log_message; d.enable_validation = argc > 5;
    rhi_t *r = nullptr; CHECK(rhi_init(&d, &r));
    constexpr uint32_t W = 1920, H = 1080;
    rhi_target_desc_t hd{W, H, 1, RHI_TARGET_FORMAT_RGBA16_FLOAT}, sd{W, H, 1, RHI_TARGET_FORMAT_RGBA8_UNORM};
    rhi_target_t hdr = 0, dst = 0; rhi_texture_t ht = 0, depth = 0, dt = 0;
    CHECK(rhi_create_target_with_depth(r, &hd, &hdr, &ht, &depth)); CHECK(rhi_create_target(r, &sd, &dst, &dt));
    const uint32_t indices[] = {0, 1, 2, 0, 2, 3}; rhi_buffer_desc_t id{sizeof indices, indices}; rhi_buffer_t ib = 0; CHECK(rhi_create_buffer(r, &id, &ib));
    std::vector<unsigned char> large(4u * 1024u * 1024u, 0x5a); rhi_buffer_desc_t pd{256, nullptr}, ld{large.size(), nullptr}; rhi_buffer_t pb = 0, lb = 0;
    CHECK(rhi_create_buffer(r, &pd, &pb)); CHECK(rhi_create_buffer(r, &ld, &lb));
    const uint8_t green[] = {0, 255, 0, 255}; rhi_texture_desc_t td{1, 1, green}; rhi_texture_t tex = 0; CHECK(rhi_create_texture(r, &td, &tex));
    rhi_sampler_desc_t sampd{RHI_FILTER_NEAREST, RHI_ADDRESS_CLAMP}; rhi_sampler_t sampler = 0; CHECK(rhi_create_sampler(r, &sampd, &sampler));
    rhi_auto_bind_t bind[] = {{0,0,RHI_RESOURCE_BUFFER},{4,1,RHI_RESOURCE_BUFFER},{8,2,RHI_RESOURCE_BUFFER},{12,3,RHI_RESOURCE_TEXTURE},{16,4,RHI_RESOURCE_TEXTURE},{20,5,RHI_RESOURCE_SAMPLER}};
    rhi_pipeline_desc_t mp{}; mp.vertex.backend_data = mesh_vs.data(); mp.vertex.backend_data_size = mesh_vs.size(); mp.fragment.backend_data = mesh_ps.data(); mp.fragment.backend_data_size = mesh_ps.size(); mp.push_size = 64; mp.auto_bind = bind; mp.auto_bind_count = 6;
    rhi_raster_state_t mr{RHI_DEPTH_LESS, 1, RHI_BLEND_OPAQUE, RHI_CULL_NONE, RHI_FRONT_CCW}; rhi_pipeline_t mesh = 0; CHECK(rhi_create_target_raster_pipeline(r, &mp, &mr, RHI_TARGET_FORMAT_RGBA16_FLOAT, &mesh));
    rhi_auto_bind_t b{0,0,RHI_RESOURCE_TEXTURE}; rhi_pipeline_desc_t pp{}; pp.vertex.backend_data = present_vs.data(); pp.vertex.backend_data_size = present_vs.size(); pp.fragment.backend_data = present_ps.data(); pp.fragment.backend_data_size = present_ps.size(); pp.push_size = 4; pp.auto_bind = &b; pp.auto_bind_count = 1;
    rhi_raster_state_t pr{RHI_DEPTH_OFF, 0, RHI_BLEND_OPAQUE, RHI_CULL_NONE, RHI_FRONT_CCW}; rhi_pipeline_t present = 0; CHECK(rhi_create_target_raster_pipeline(r, &pp, &pr, RHI_TARGET_FORMAT_RGBA8_UNORM, &present));
    const float clear[] = {0, 0, 0, 1}; std::vector<unsigned char> pixels(static_cast<size_t>(W) * H * 4u); rhi_target_readback_desc_t rb{pixels.data(), pixels.size(), W * 4u};
    rhi_buffer_t old = 0; Stats frames[6]{}; rhi_stats_t total{};
    for (unsigned frame = 0; frame < 6; ++frame) {
        const float shift = frame & 1u ? 0.22f : -0.22f;
        const float vertices[][8] = {{-0.18f+shift,-0.18f,0,0,0,1,0,0},{0.18f+shift,-0.18f,0,0,0,1,1,0},{0.18f+shift,0.18f,0,0,0,1,1,1},{-0.18f+shift,0.18f,0,0,0,1,0,1}};
        float params[64]{}; for (unsigned i = 0; i < 4; ++i) { params[i*5] = 1; params[16+i*5] = 1; params[48+i*5] = 1; } params[62] = 0.5f;
        CHECK(rhi_begin_frame(r)); CHECK(rhi_update_buffer(r, pb, 0, params, sizeof params)); CHECK(rhi_update_buffer(r, lb, 0, large.data(), large.size()));
        rhi_buffer_t vb = 0; CHECK(rhi_upload_buffer(r, vertices, sizeof vertices, &vb)); CHECK(rhi_begin_target(r, hdr, clear)); CHECK(rhi_set_pipeline(r, mesh));
        uint32_t words[16] = {vb,pb,lb,tex,tex,sampler,0,0,bits(1),bits(1),bits(1),bits(1),1,0,0,0};
        if (old) { words[0] = old; if (rhi_push_constants(r, words, sizeof words) != RHI_ERROR_INVALID_HANDLE) { std::fprintf(stderr, "stale handle accepted at frame %u\n", frame); return 3; } words[0] = vb; }
        CHECK(rhi_push_constants(r, words, sizeof words)); CHECK(rhi_draw_indexed(r, ib, 6, 0, 0, 1, 0)); CHECK(rhi_end_target(r));
        CHECK(rhi_begin_target(r, dst, clear)); CHECK(rhi_set_pipeline(r, present)); CHECK(rhi_push_constants(r, &ht, 4)); CHECK(rhi_draw(r, 3, 0)); CHECK(rhi_end_target(r)); CHECK(rhi_end_frame(r)); CHECK(rhi_target_readback(r, dst, &rb));
        frames[frame] = inspect(pixels, W, H); std::printf("frame %u: nonblack=%llu green=%llu centroid=(%llu,%llu)\n", frame, (unsigned long long)frames[frame].nonblack, (unsigned long long)frames[frame].green, (unsigned long long)(frames[frame].nonblack ? frames[frame].xsum / frames[frame].nonblack : 0), (unsigned long long)(frames[frame].nonblack ? frames[frame].ysum / frames[frame].nonblack : 0)); old = vb;
    }
    CHECK(rhi_stats(r, &total));
    const bool moved = frames[0].nonblack && frames[1].nonblack && frames[0].xsum / frames[0].nonblack != frames[1].xsum / frames[1].nonblack;
    bool stable = true;
    for (unsigned i=0; i<6; ++i) {
        const auto &pose = frames[i%2];
        const auto &actual = frames[i];
        stable &= actual.green > 1000 && actual.nonblack == actual.green &&
                  actual.green == pose.green && actual.xsum == pose.xsum && actual.ysum == pose.ysum;
    }
    const bool uploaded = total.uploaded_bytes == pd.size + large.size() + 4*8*sizeof(float) && total.uploads == 3;
    std::printf("dynamic geometry: moved=%s stable=%s uploaded_bytes=%llu uploads=%u\n", moved ? "yes" : "no", stable ? "yes" : "no", (unsigned long long)total.uploaded_bytes, total.uploads);
    CHECK(rhi_destroy_buffer(r, ib)); CHECK(rhi_destroy_buffer(r, pb)); CHECK(rhi_destroy_buffer(r, lb)); CHECK(rhi_destroy_texture(r, tex)); CHECK(rhi_destroy_sampler(r, sampler)); CHECK(rhi_destroy_target(r, hdr)); CHECK(rhi_destroy_target(r, dst)); CHECK(rhi_destroy_pipeline(r, mesh)); CHECK(rhi_destroy_pipeline(r, present)); rhi_shutdown(r);
    return moved && stable && uploaded && !validation_errors ? 0 : 4;
}
