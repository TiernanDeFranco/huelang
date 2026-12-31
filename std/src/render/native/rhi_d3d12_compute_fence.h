/* Internal queue-completion protocol for the private synchronous map.
 * The mock test instantiates these exact templates with a deterministic fake
 * queue; the provider instantiates them with direct D3D12 calls. No callback
 * interface or dynamic dispatch is added to the public RHI. */
#ifndef HUE_RHI_D3D12_COMPUTE_FENCE_H
#define HUE_RHI_D3D12_COMPUTE_FENCE_H
#include <stdint.h>
namespace hue_compute {
enum class Completion { complete, removed, unknown };
enum class Submission { complete, limit, failed };
struct FenceState {
    uint64_t attempted=0,accepted=0,pending=0;
    bool submitted=false;
    // Preserve an initial attempt, one immediate recovery and one shutdown
    // recovery. UINT64_MAX is reserved as the D3D12 device-removed sentinel.
    bool can_submit()const{return !submitted&&attempted<=UINT64_MAX-4;}
};
template<class Ops>
bool issue(FenceState&state,Ops&ops){
    if(!state.submitted||state.pending||state.attempted>=UINT64_MAX-1)return false;
    const uint64_t serial=++state.attempted;
    if(!ops.signal(serial))return false;
    state.accepted=serial;state.pending=serial;return true;
}
static inline Completion finish(FenceState&state,Completion result){
    if(result!=Completion::unknown){state.submitted=false;state.pending=0;}
    return result;
}
template<class Ops>
Completion drain(FenceState&state,Ops&ops){
    if(!state.submitted)return Completion::complete;
    if(ops.removed())return finish(state,Completion::removed);
    if(!state.pending&&!issue(state,ops))
        return finish(state,ops.removed()?Completion::removed:Completion::unknown);
    // Only a successfully accepted Signal can ever create a wait value.
    return finish(state,ops.wait(state.pending));
}
template<class Ops>
Submission submit(FenceState&state,Ops&ops){
    if(!state.can_submit())return Submission::limit;
    if(ops.removed())return Submission::failed;
    state.submitted=true;
    ops.execute();
    if(!issue(state,ops)){
        // One fresh accepted recovery point can drain the unknown submission.
        // Even if safe, the original operation failed: do not expose output.
        (void)drain(state,ops);
        return Submission::failed;
    }
    return drain(state,ops)==Completion::complete?Submission::complete:Submission::failed;
}
}
#endif
