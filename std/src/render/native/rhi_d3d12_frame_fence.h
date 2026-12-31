/* Asynchronous graphics queue. Accepted signals are the only fence values
 * used for retirement; a submitted list without a signal has no safe value. */
#ifndef HUE_RHI_D3D12_FRAME_FENCE_H
#define HUE_RHI_D3D12_FRAME_FENCE_H
#include "rhi_d3d12_compute_fence.h"
namespace hue_frame {
using hue_compute::Completion;
struct FenceState {
    uint64_t attempted=0,accepted=0;
    bool unfenced=false;
    bool can_submit() const { return !unfenced&&attempted<=UINT64_MAX-4; }
};
template<class Ops>
bool issue(FenceState& state,Ops& ops){
    if(!state.unfenced||state.attempted>=UINT64_MAX-1)return false;
    const uint64_t candidate=++state.attempted;
    if(!ops.signal(candidate))return false;
    state.accepted=candidate;state.unfenced=false;return true;
}
template<class Ops>
Completion drain(FenceState& state,Ops& ops){
    if(!state.unfenced&&!state.accepted)return Completion::complete;
    if(ops.removed())return Completion::removed;
    if(state.unfenced&&!issue(state,ops))
        return ops.removed()?Completion::removed:Completion::unknown;
    return ops.wait(state.accepted);
}
// Ordinary successful frames are asynchronous: no host wait here.
template<class Ops>
bool submit(FenceState& state,Ops& ops){
    if(!state.can_submit())return false;
    state.unfenced=true;
    ops.execute();
    if(issue(state,ops))return true;
    // The operation still failed. One fresh queue fence can prove safe
    // retirement, but may not turn the original submission into success.
    (void)drain(state,ops);
    return false;
}
}
#endif
