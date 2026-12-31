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
    {hue_frame::FenceState s;FakeOps o;
     CHECK(hue_frame::submit(s,o)&&o.executes==1&&o.signals==1&&!o.waits&&s.accepted==1&&!s.unfenced);
     CHECK(hue_frame::submit(s,o)&&o.executes==2&&o.signals==2&&!o.waits&&s.accepted==2);
     CHECK(hue_frame::drain(s,o)==Completion::complete&&o.waited[0]==2&&o.valid);}
    {hue_frame::FenceState s;FakeOps o;o.accepted[0]=false;
     CHECK(!hue_frame::submit(s,o)&&o.executes==1&&s.accepted==2&&!s.unfenced&&o.waited[0]==2&&o.valid);}
    {hue_frame::FenceState s;FakeOps o;o.accepted[1]=o.accepted[2]=false;
     CHECK(hue_frame::submit(s,o));
     CHECK(!hue_frame::submit(s,o)&&s.unfenced&&s.accepted==1&&!o.waits);
     CHECK(!hue_frame::submit(s,o)&&o.executes==2); // No reset/reuse after unfenced execution.
     o.dead=true;CHECK(hue_frame::drain(s,o)==Completion::removed&&!o.waits&&o.valid);}
    {hue_frame::FenceState s;FakeOps o;o.accepted[0]=o.accepted[1]=false;
     CHECK(!hue_frame::submit(s,o)&&s.unfenced&&!s.accepted&&!o.waits);
     CHECK(hue_frame::drain(s,o)==Completion::complete&&!s.unfenced&&o.waited[0]==3&&o.valid);}
    {hue_frame::FenceState s;FakeOps o;o.accepted[0]=o.accepted[1]=o.accepted[2]=false;
     CHECK(!hue_frame::submit(s,o)&&s.unfenced&&!o.waits);
     CHECK(hue_frame::drain(s,o)==Completion::unknown&&s.unfenced&&!o.waits&&o.valid);}
    {hue_frame::FenceState s;FakeOps o;o.answers[0]=Completion::unknown;
     CHECK(hue_frame::submit(s,o)&&!o.waits);
     CHECK(hue_frame::drain(s,o)==Completion::unknown&&s.accepted==1&&o.waited[0]==1);
     CHECK(hue_frame::drain(s,o)==Completion::complete&&o.waited[1]==1&&o.valid);}
    {hue_frame::FenceState s;FakeOps o;s.attempted=UINT64_MAX-3;
     CHECK(!hue_frame::submit(s,o)&&!o.executes&&!o.signals&&!o.waits);}
    std::puts("PASS asynchronous graphics completion fake queue: no normal waits; accepted-only recovery, timeout, removal, exhaustion");
    std::puts("PASS fixed map completion fake queue: accepted-only waits, recovery, timeout, removal, quarantine, no output publication, serial exhaustion");
    return 0;
}
extern "C" int hue_test_compute_graphics_queue_gate(rhi_t*r,uint32_t kernel,const uint32_t*input,uint32_t*out,uint32_t count){
    const auto*state=static_cast<const Device*>(rhi_backend_state_if(r,rhi_d3d12_backend()));CHECK(state);
    auto*d=const_cast<Device*>(state);
    CHECK(!d->recording&&!d->compute.completion.submitted);
    // A real queue gate proves end_frame publishes only an accepted serial,
    // rotates the frame, and does not synchronously wait for that serial.
    CHECK(idle(d)==RHI_OK);
    CHECK(rhi_begin_frame(r)==RHI_OK);
    const UINT recorded_frame=d->current;
    const UINT64 before_serial=d->graphics.accepted;
    ComPtr<ID3D12Fence> frame_gate;
    CHECK(SUCCEEDED(d->device->CreateFence(0,D3D12_FENCE_FLAG_NONE,IID_PPV_ARGS(&frame_gate))));
    std::atomic<bool> frame_returned{false},frame_timeout{false},frame_armed{false};
    std::thread frame_opener([&](){
        while(!frame_armed.load(std::memory_order_acquire))Sleep(1);
        for(unsigned i=0;i<1000&&!frame_returned.load(std::memory_order_acquire);++i)Sleep(1);
        if(!frame_returned.load(std::memory_order_acquire))frame_timeout.store(true,std::memory_order_release);
        (void)frame_gate->Signal(1);
    });
    const auto gate_status=d->queue->Wait(frame_gate.Get(),1);
    frame_armed.store(true,std::memory_order_release);
    if(FAILED(gate_status)){frame_returned.store(true,std::memory_order_release);frame_opener.join();return 1;}
    const auto frame_result=rhi_end_frame(r);
    const auto frame_serial=d->graphics.accepted;
    const auto completed=d->fence->GetCompletedValue();
    frame_returned.store(true,std::memory_order_release);frame_opener.join();
    CHECK(frame_result==RHI_OK&&!frame_timeout.load(std::memory_order_acquire)&&
          frame_serial==before_serial+1&&d->frame[recorded_frame].fence==frame_serial&&
          d->current==(recorded_frame+1)%frames&&completed<frame_serial&&idle(d)==RHI_OK);
    for(const auto&f:d->frame)for(const auto&resource:f.transfer)CHECK(!resource);
    std::puts("PASS native graphics frame remains asynchronous; accepted fence retires after queue gate");
    // A terminal-device guard must not retire a resource against the
    // previous accepted serial while a later execution is unfenced.
    const uint32_t payload=0x12345678;const rhi_buffer_desc_t bd={sizeof payload,&payload};rhi_buffer_t handle=0;
    CHECK(rhi_create_buffer(r,&bd,&handle)==RHI_OK&&handle);
    auto*slot=find(d->buffer_slot,buffer_kind,handle);CHECK(slot&&slot->data);
    const auto generation=slot->generation;const auto pending=d->pending_count;
    const auto recorded=d->graphics;
    d->graphics.unfenced=true;d->failed=true;
    const bool protected_slot=destroy_buffer(d,handle)==RHI_ERROR_BACKEND&&
        begin_recording(d,true)==RHI_ERROR_BACKEND&&slot->live&&slot->generation==generation&&
        slot->data&&d->pending_count==pending;
    // No actual unfenced submission was injected here; restore before the
    // remaining real GPU oracle. The deterministic protocol above covers it.
    d->graphics=recorded;d->failed=false;
    CHECK(protected_slot&&rhi_destroy_buffer(r,handle)==RHI_OK);
    for(const auto&f:d->frame)for(const auto&resource:f.transfer)CHECK(!resource);


    const UINT frame=d->current;
    const UINT64 issued=d->graphics.accepted,first=d->frame[0].fence,second=d->frame[1].fence,gpu_ns=d->gpu_ns;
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
    CHECK(d->current==frame&&d->graphics.accepted==issued&&d->frame[0].fence==first&&d->frame[1].fence==second&&
          d->gpu_ns==gpu_ns&&!d->recording&&!d->compute.completion.submitted);
    std::printf("PASS same graphics queue gated before compute, %lld ms, frame allocators/fences/stats unaffected\n",(long long)elapsed);
    return 0;
}
