/* Only this native test TU includes the implementation to observe the actual
 * selected private queue/frame state; the public Hue DLL is separately built
 * from uninstrumented provider source. No diagnostic RHI ABI is added. */
#include "rhi_d3d12.cpp"
#include <thread>
#include <chrono>
#include <cstdio>
#define CHECK(x) do{if(!(x)){std::fprintf(stderr,"compute completion line %d: %s\n",__LINE__,#x);return 1;}}while(0)
using hue_compute::Completion;
using hue_compute::FenceState;
using hue_compute::Submission;
struct FakeOps {
    bool accepted[3]={true,true,true};
    Completion answers[3]={Completion::complete,Completion::complete,Completion::complete};
    uint64_t serials[3]{},waited[3]{},last_accepted=0;
    unsigned signals=0,waits=0,executes=0;
    bool dead=false,valid=true;
    void execute(){++executes;}
    bool removed(){return dead;}
    bool signal(uint64_t value){
        if(signals>=3){valid=false;return false;}
        serials[signals]=value;
        const bool ok=accepted[signals++];
        if(ok)last_accepted=value;
        return ok;
    }
    Completion wait(uint64_t value){
        if(waits>=3||value!=last_accepted||!value){valid=false;return Completion::unknown;}
        waited[waits]=value;
        return answers[waits++];
    }
};
extern "C" int hue_test_compute_completion_protocol(){
    {FenceState s;FakeOps o;
     CHECK(hue_compute::submit(s,o)==Submission::complete&&o.executes==1&&o.signals==1&&o.waits==1&&o.waited[0]==1);
     CHECK(!s.submitted&&!s.pending&&s.attempted==1&&s.accepted==1&&o.valid);}
    {FenceState s;FakeOps o;o.accepted[0]=false;
     uint32_t caller=0xdeadbeef;
     if(hue_compute::submit(s,o)==Submission::complete)caller=42;
     CHECK(caller==0xdeadbeef&&o.signals==2&&o.serials[0]==1&&o.serials[1]==2&&o.waits==1&&o.waited[0]==2);
     CHECK(!s.submitted&&!s.pending&&s.accepted==2&&o.valid);}
    {FenceState s;FakeOps o;o.accepted[0]=o.accepted[1]=false;
     CHECK(hue_compute::submit(s,o)==Submission::failed&&s.submitted&&!s.pending&&!s.accepted&&o.waits==0);
     CHECK(hue_compute::submit(s,o)==Submission::limit&&o.executes==1);
     CHECK(hue_compute::drain(s,o)==Completion::complete&&!s.submitted&&o.serials[2]==3&&o.waited[0]==3&&o.valid);}
    {FenceState s;FakeOps o;o.accepted[0]=o.accepted[1]=o.accepted[2]=false;
     CHECK(hue_compute::submit(s,o)==Submission::failed&&s.submitted&&o.waits==0);
     CHECK(hue_compute::drain(s,o)==Completion::unknown&&s.submitted&&!s.pending&&!s.accepted&&o.waits==0&&o.valid);}
    {FenceState s;FakeOps o;o.answers[0]=Completion::unknown;
     CHECK(hue_compute::submit(s,o)==Submission::failed&&s.submitted&&s.pending==1);
     CHECK(hue_compute::drain(s,o)==Completion::complete&&!s.submitted&&o.signals==1&&o.waits==2&&o.waited[1]==1&&o.valid);}
    {FenceState s;FakeOps o;o.answers[0]=Completion::unknown;
     CHECK(hue_compute::submit(s,o)==Submission::failed&&s.submitted);
     o.dead=true;CHECK(hue_compute::drain(s,o)==Completion::removed&&!s.submitted&&o.waits==1);}
    {FenceState s;FakeOps o;o.dead=true;
     CHECK(hue_compute::submit(s,o)==Submission::failed&&!s.submitted&&!o.executes&&!o.signals&&!o.waits);}
    {FenceState s;FakeOps o;s.attempted=UINT64_MAX-3;
     CHECK(hue_compute::submit(s,o)==Submission::limit&&!o.executes&&!o.signals&&!o.waits);}
    std::puts("PASS fixed map completion fake queue: accepted-only waits, recovery, timeout, removal, quarantine, no output publication, serial exhaustion");
    return 0;
}
extern "C" int hue_test_compute_graphics_queue_gate(rhi_t*r,uint32_t kernel,const uint32_t*input,uint32_t*out,uint32_t count){
    const auto*state=static_cast<const Device*>(rhi_backend_state_if(r,rhi_d3d12_backend()));CHECK(state);
    auto*d=const_cast<Device*>(state);
    CHECK(!d->recording&&!d->compute.completion.submitted);
    const UINT frame=d->current;
    const UINT64 issued=d->issued,first=d->frame[0].fence,second=d->frame[1].fence,gpu_ns=d->gpu_ns;
    ComPtr<ID3D12Fence> gate;
    CHECK(SUCCEEDED(d->device->CreateFence(0,D3D12_FENCE_FLAG_NONE,IID_PPV_ARGS(&gate))));
    std::atomic<bool> armed{false},released{false};
    std::thread opener([&](){
        while(!armed.load(std::memory_order_acquire))Sleep(1);
        Sleep(150);
        if(SUCCEEDED(gate->Signal(1)))released.store(true,std::memory_order_release);
    });
    const HRESULT gate_wait=d->queue->Wait(gate.Get(),1);
    armed.store(true,std::memory_order_release);
    if(FAILED(gate_wait)){opener.join();return 1;}
    const auto begin=std::chrono::steady_clock::now();
    const auto rc=rhi_run_compute(r,kernel,input,out,count);
    const auto elapsed=std::chrono::duration_cast<std::chrono::milliseconds>(std::chrono::steady_clock::now()-begin).count();
    const bool completed_after_gate=released.load(std::memory_order_acquire);
    opener.join();
    CHECK(rc==RHI_OK&&completed_after_gate&&elapsed>=75);
    CHECK(d->current==frame&&d->issued==issued&&d->frame[0].fence==first&&d->frame[1].fence==second&&
          d->gpu_ns==gpu_ns&&!d->recording&&!d->compute.completion.submitted);
    std::printf("PASS same graphics queue gated before compute, %lld ms, frame allocators/fences/stats unaffected\n",(long long)elapsed);
    return 0;
}
