/* ABI/state oracle only. No native GPU or claim that arbitrary SPIR-V is safe. */
#if defined(_WIN32)
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#else
#define _DEFAULT_SOURCE
#include <sys/mman.h>
#include <unistd.h>
#endif
#define RHI_IMPLEMENTATION
#include "rhi.h"
#include "hue_compute.c"
#include <stdio.h>
#include <string.h>
#define CHECK(x) do{if(!(x)){fprintf(stderr,"line %d: %s\n",__LINE__,#x);return 1;}}while(0)
static unsigned calls,stored,destroyed,dispatched,updated,fail;
static rhi_result_t mock_init(const rhi_device_desc_t*d,void**out){(void)d;*out=NULL;return RHI_OK;}
static void mock_shutdown(void*s){(void)s;}
static uint32_t mock_bindless(const void*s){(void)s;return 0;}
static rhi_result_t mock_buffer(void*s,const rhi_buffer_desc_t*d,rhi_buffer_t*out){(void)s;(void)d;*out=7;return RHI_OK;}
static rhi_result_t mock_texture(void*s,const rhi_texture_desc_t*d,rhi_texture_t*out){(void)s;(void)d;*out=8;return RHI_OK;}
static rhi_result_t mock_sampler(void*s,const rhi_sampler_desc_t*d,rhi_sampler_t*out){(void)s;(void)d;*out=9;return RHI_OK;}
static rhi_result_t mock_pipeline(void*s,const rhi_pipeline_desc_t*d,rhi_pipeline_t*out){(void)s;(void)d;*out=10;return RHI_OK;}
static rhi_result_t mock_destroy_buffer(void*s,uint32_t h){(void)s;if(h==42)++destroyed;return RHI_OK;}
static rhi_result_t mock_destroy(void*s,uint32_t h){(void)s;(void)h;return RHI_OK;}
static rhi_result_t mock_upload(void*s,const void*d,size_t n,rhi_buffer_t*out){(void)s;(void)d;(void)n;*out=11;return RHI_OK;}
static rhi_result_t mock_frame(void*s){(void)s;return RHI_OK;}
static rhi_result_t mock_pass(void*s,const rhi_pass_desc_t*d){(void)s;(void)d;return RHI_OK;}
static rhi_result_t mock_push(void*s,const void*d,uint32_t n){(void)s;(void)d;(void)n;return RHI_OK;}
static rhi_result_t mock_draw(void*s,uint32_t n,uint32_t i){(void)s;(void)n;(void)i;return RHI_OK;}
static rhi_result_t mock_update(void*s,rhi_buffer_t h,size_t o,const void*d,size_t n){
    (void)s;(void)o;(void)d;(void)n;if(h!=42)return RHI_ERROR_INVALID_HANDLE;++updated;return RHI_OK;
}
static rhi_result_t mock_limits(const void*s,rhi_resident_limits_t*out){
    (void)s;++calls;*out=(rhi_resident_limits_t){8,1024*1024,256,65535,16,64};
    if(fail==1)return RHI_ERROR_BACKEND;
    if(fail==2)out->max_bindings=9;
    return RHI_OK;
}
static rhi_result_t mock_storage(void*s,const rhi_storage_desc_t*d,rhi_buffer_t*out){
    (void)s;++calls;++stored;*out=42;
    if(d->size!=1680||d->access!=3)return RHI_ERROR_INVALID_ARGUMENT;
    if(fail==1)return RHI_ERROR_BACKEND;
    if(fail==2)*out=0;
    return RHI_OK;
}
static rhi_result_t mock_resident_pipeline(void*s,const uint32_t *w,size_t n,rhi_pipeline_t*out){
    rhi_resident_packet_t p;(void)s;++calls;
    if(rhi_resident_parse_packet(w,n,&p)!=RHI_OK||p.binding_count!=2||p.group_count!=5||
       p.bindings[0].access!=1||p.bindings[1].access!=3||p.bindings[1].min_bytes!=1680)
        return RHI_ERROR_INVALID_ARGUMENT;
    *out=43;if(fail==1)return RHI_ERROR_BACKEND;if(fail==2)*out=0;return RHI_OK;
}
static rhi_result_t mock_dispatch(void*s,rhi_pipeline_t h,const rhi_buffer_t*b,uint32_t n,uint32_t groups){
    (void)s;++calls;++dispatched;
    /* This is a mock of the provider's pipeline-specific check, not GPU work. */
    return h==43&&n==2&&b[0]==41&&b[1]==42&&groups==5?RHI_OK:RHI_ERROR_INVALID_ARGUMENT;
}
static rhi_result_t mock_resident_destroy(void*s,rhi_pipeline_t h){(void)s;++calls;return h==43?RHI_OK:RHI_ERROR_INVALID_HANDLE;}
static rhi_backend_ext_t full;
static rhi_resident_compute_backend_t resident;
static void setup(void){
    full=(rhi_backend_ext_t){0};
    full.core=(rhi_backend_t){RHI_BACKEND_RESIDENT_COMPUTE_ABI_VERSION,mock_init,mock_shutdown,mock_bindless,
      mock_buffer,mock_texture,mock_sampler,mock_pipeline,mock_destroy_buffer,mock_destroy,mock_destroy,mock_destroy,
      mock_upload,mock_frame,mock_pass,mock_destroy,mock_push,mock_draw,mock_frame,mock_frame};
    full.update_buffer=mock_update;
    resident=(rhi_resident_compute_backend_t){RHI_RESIDENT_COMPUTE_TABLE_VERSION,mock_limits,mock_storage,
        mock_resident_pipeline,mock_dispatch,mock_resident_destroy};
    full.resident_compute=&resident;
}
static int legacy_guard(void){
    const size_t sizes[]={0,sizeof(rhi_backend_t),offsetof(rhi_backend_ext_t,texture_chain),
      offsetof(rhi_backend_ext_t,draw_indexed),offsetof(rhi_backend_ext_t,create_raster_pipeline),
      offsetof(rhi_backend_ext_t,update_buffer),offsetof(rhi_backend_ext_t,create_target_raster_pipeline),
      offsetof(rhi_backend_ext_t,spirv_file_reload),offsetof(rhi_backend_ext_t,cache_identity),
      offsetof(rhi_backend_ext_t,resident_compute),offsetof(rhi_backend_ext_t,compacted_draw),sizeof(rhi_backend_ext_t)};
    size_t page;char *mem;
#if defined(_WIN32)
    SYSTEM_INFO sys;DWORD protection;GetSystemInfo(&sys);page=sys.dwPageSize;
    mem=VirtualAlloc(NULL,page*2,MEM_RESERVE|MEM_COMMIT,PAGE_READWRITE);
    CHECK(mem&&VirtualProtect(mem+page,page,PAGE_NOACCESS,&protection));
#else
    page=(size_t)sysconf(_SC_PAGESIZE);
    mem=mmap(NULL,page*2,PROT_READ|PROT_WRITE,MAP_PRIVATE|MAP_ANON,-1,0);
    CHECK(mem!=MAP_FAILED&&!mprotect(mem+page,page,PROT_NONE));
#endif
    const rhi_storage_desc_t desc={1680,NULL,3};
    for(uint32_t v=1;v<=11;++v){
        full.core.abi_version=v;full.resident_compute=NULL;full.compacted_draw=NULL;
        void *table=mem+page-sizes[v];memcpy(table,&full,sizes[v]);
        const rhi_device_desc_t d={.backend=table};rhi_t*r=NULL;
        CHECK(rhi_init(&d,&r)==RHI_OK&&r);
        rhi_resident_limits_t limits,zero={0};memset(&limits,0xa5,sizeof limits);
        uint32_t out=99;
        CHECK(rhi_resident_limits(r,&limits)==RHI_ERROR_UNSUPPORTED&&!memcmp(&limits,&zero,sizeof zero));
        CHECK(rhi_create_resident_storage(r,&desc,&out)==RHI_ERROR_UNSUPPORTED&&!out);
        CHECK(rhi_destroy_resident_pipeline(r,43)==RHI_ERROR_UNSUPPORTED);
        rhi_compaction_limits_t compact_limits,compact_zero={0};memset(&compact_limits,0xa5,sizeof compact_limits);
        out=99;CHECK(rhi_compaction_limits(r,&compact_limits)==RHI_ERROR_UNSUPPORTED&&!memcmp(&compact_limits,&compact_zero,sizeof compact_zero));
        CHECK(rhi_prepare_compacted_draw(r,7,3,0,0,65536,&out)==RHI_ERROR_UNSUPPORTED&&!out);
        CHECK(rhi_destroy_compacted_draw(r,44)==RHI_ERROR_UNSUPPORTED);
        CHECK(rhi_begin_frame(r)==RHI_OK);
        const uint32_t handles[]={41,42};
        CHECK(rhi_dispatch_resident(r,43,handles,2,5)==RHI_ERROR_UNSUPPORTED);
        CHECK(rhi_compact_indices(r,44,41,42,0)==RHI_ERROR_UNSUPPORTED);
        const rhi_pass_desc_t pass={0};CHECK(rhi_begin_pass(r,&pass)==RHI_OK);
        CHECK(rhi_set_pipeline(r,10)==RHI_OK);
        CHECK(rhi_draw_indexed_compacted(r,44,0)==RHI_ERROR_UNSUPPORTED);
        CHECK(rhi_end_pass(r)==RHI_OK);
        CHECK(rhi_end_frame(r)==RHI_OK);rhi_shutdown(r);
    }
    // Unknown nested table contains exactly its 4-byte version at the guard.
    // The dispatcher must reject without inspecting absent callback fields.
    uint32_t *nested=(uint32_t*)(mem+page-sizeof(uint32_t));*nested=99;
    full.core.abi_version=10;full.resident_compute=(const void*)nested;
    rhi_t fake={.backend=&full.core};rhi_resident_limits_t limits,zero={0};
    CHECK(rhi_resident_limits(&fake,&limits)==RHI_ERROR_UNSUPPORTED&&!memcmp(&limits,&zero,sizeof zero));
    full.core.abi_version=11;full.compacted_draw=(const void*)nested;
    rhi_compaction_limits_t cl,cz={0};memset(&cl,0xa5,sizeof cl);
    CHECK(rhi_compaction_limits(&fake,&cl)==RHI_ERROR_UNSUPPORTED&&!memcmp(&cl,&cz,sizeof cz));
    full.core.abi_version=12;const rhi_device_desc_t d={.backend=&full.core};rhi_t*r=NULL;
    CHECK(rhi_init(&d,&r)==RHI_ERROR_UNSUPPORTED&&!r);
#if defined(_WIN32)
    CHECK(VirtualFree(mem,0,MEM_RELEASE));
#else
    CHECK(!munmap(mem,page*2));
#endif
    return 0;
}
/* Dispatch proxy tests API negotiation only, not GPU execution or ownership. */
static unsigned compact_calls;
static rhi_result_t compact_limits(const void*s,rhi_compaction_limits_t*out){
    (void)s;++compact_calls;*out=(rhi_compaction_limits_t){65536,8};
    if(fail==1)return RHI_ERROR_BACKEND;
    if(fail==2)out->max_candidates=65537;
    return RHI_OK;
}
static rhi_result_t compact_prepare(void*s,rhi_buffer_t indices,uint32_t count,uint32_t first,
        int32_t base,uint32_t capacity,rhi_pipeline_t*out){
    (void)s;++compact_calls;*out=44;
    if(indices!=7||count!=6||first!=3||base!=-2||capacity!=65536)return RHI_ERROR_INVALID_ARGUMENT;
    if(fail==1)return RHI_ERROR_BACKEND;
    if(fail==2)*out=0;
    return RHI_OK;
}
static rhi_result_t compact_dispatch(void*s,rhi_pipeline_t plan,rhi_buffer_t mask,rhi_buffer_t ids,uint32_t n){
    (void)s;++compact_calls;return plan==44&&mask==41&&ids==42&&n<=65536?RHI_OK:RHI_ERROR_INVALID_HANDLE;
}
static rhi_result_t compact_draw(void*s,rhi_pipeline_t plan,uint32_t offset){
    (void)s;++compact_calls;return plan==44&&offset==4?RHI_OK:RHI_ERROR_INVALID_HANDLE;
}
static rhi_result_t compact_destroy(void*s,rhi_pipeline_t plan){
    (void)s;++compact_calls;return plan==44?RHI_OK:RHI_ERROR_INVALID_HANDLE;
}
static int compact_abi(void){
    setup();full.core.abi_version=11;
    rhi_compacted_draw_backend_t ops={1,compact_limits,compact_prepare,compact_dispatch,compact_draw,compact_destroy};
    full.compacted_draw=&ops;
    const rhi_device_desc_t desc={.backend=&full.core};rhi_t*r=NULL;
    CHECK(rhi_init(&desc,&r)==RHI_OK&&r);
    rhi_resident_limits_t rl;CHECK(rhi_resident_limits(r,&rl)==RHI_OK&&rl.max_bindings==8);
    rhi_compaction_limits_t cl,cz={0};uint32_t plan=99;
    ops.draw=NULL;CHECK(hue_compute_compaction_limits(r,&cl)==RHI_ERROR_UNSUPPORTED&&!memcmp(&cl,&cz,sizeof cz));
    CHECK(!compact_calls);ops.draw=compact_draw;
    fail=1;CHECK(hue_compute_compaction_limits(r,&cl)==RHI_ERROR_BACKEND&&!memcmp(&cl,&cz,sizeof cz));
    fail=2;CHECK(hue_compute_compaction_limits(r,&cl)==RHI_ERROR_UNSUPPORTED&&!memcmp(&cl,&cz,sizeof cz));
    fail=0;CHECK(hue_compute_compaction_limits(r,&cl)==RHI_OK&&cl.max_candidates==65536&&cl.max_plans==8);
    unsigned old=compact_calls;
    CHECK(rhi_prepare_compacted_draw(r,0,6,3,-2,65536,&plan)==RHI_ERROR_INVALID_ARGUMENT&&!plan);
    CHECK(rhi_prepare_compacted_draw(r,7,6,UINT32_MAX,-2,65536,&plan)==RHI_ERROR_LIMIT&&!plan);
    CHECK(rhi_prepare_compacted_draw(r,7,6,3,-2,65537,&plan)==RHI_ERROR_LIMIT&&!plan);
    CHECK(rhi_prepare_compacted_draw(r,7,6,3,-2,0,&plan)==RHI_ERROR_INVALID_ARGUMENT&&!plan);
    CHECK(compact_calls==old);
    fail=1;CHECK(rhi_prepare_compacted_draw(r,7,6,3,-2,65536,&plan)==RHI_ERROR_BACKEND&&!plan);
    fail=2;CHECK(rhi_prepare_compacted_draw(r,7,6,3,-2,65536,&plan)==RHI_ERROR_BACKEND&&!plan);
    fail=0;CHECK(rhi_prepare_compacted_draw(r,7,6,3,-2,65536,&plan)==RHI_OK&&plan==44);
    old=compact_calls;CHECK(rhi_compact_indices(r,plan,41,42,0)==RHI_ERROR_INVALID_STATE&&compact_calls==old);
    CHECK(rhi_begin_frame(r)==RHI_OK);
    uint32_t unused=99;
    CHECK(rhi_prepare_compacted_draw(r,7,6,3,-2,65536,&unused)==RHI_ERROR_INVALID_STATE&&!unused);
    CHECK(rhi_destroy_compacted_draw(r,plan)==RHI_ERROR_INVALID_STATE);
    CHECK(hue_compute_compact_indices(r,plan,42,42,0)==RHI_ERROR_INVALID_ARGUMENT);
    CHECK(hue_compute_compact_indices(r,plan,41,42,65537)==RHI_ERROR_LIMIT);
    CHECK(rhi_draw_indexed_compacted(r,plan,4)==RHI_ERROR_INVALID_STATE);
    CHECK(compact_calls==old);
    CHECK(hue_compute_compact_indices(r,plan,41,42,0)==RHI_OK);
    const rhi_pass_desc_t pass={0};CHECK(rhi_begin_pass(r,&pass)==RHI_OK);
    old=compact_calls;CHECK(rhi_draw_indexed_compacted(r,plan,4)==RHI_ERROR_INVALID_STATE);
    CHECK(rhi_set_pipeline(r,10)==RHI_OK);
    CHECK(rhi_draw_indexed_compacted(r,plan,1)==RHI_ERROR_INVALID_ARGUMENT);
    CHECK(rhi_draw_indexed_compacted(r,plan,128)==RHI_ERROR_INVALID_ARGUMENT);
    CHECK(rhi_compact_indices(r,plan,41,42,1)==RHI_ERROR_INVALID_STATE);
    CHECK(compact_calls==old);
    CHECK(rhi_draw_indexed_compacted(r,plan,0)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_draw_indexed_compacted(r,plan,4)==RHI_OK);
    CHECK(r->stats.draws==1&&r->stats.triangles==0);
    CHECK(rhi_end_pass(r)==RHI_OK&&rhi_end_frame(r)==RHI_OK);
    CHECK(rhi_destroy_compacted_draw(r,plan)==RHI_OK);
    rhi_shutdown(r);return 0;
}
/* A tiny synthetic envelope only, used to test structural rejection. Actual
 * compiler packet is separately passed from Rust and inspected, never run. */
static const uint32_t sample[]={0x31524348,1,1,7,35,2,5,0,
    0,1,48,35,1680,0x1234,0x5678, 1,3,48,35,1680,0x1234,0x5678,
    0x07230203,0x00010600,0,1,0};
static int packet_negatives(void){
    rhi_resident_packet_t packet,zero={0};uint32_t words[sizeof(sample)/4];
    CHECK(rhi_resident_parse_packet(sample,sizeof sample,&packet)==RHI_OK&&
          packet.group_count==5&&packet.code==sample+22&&packet.code_bytes==20);
    /* Backend 2 accepts only a structurally bounded DXBC prefix. This is
     * deliberately NOT executable bytecode; providers must validate PSV. */
    uint32_t d3d[30]={0};memcpy(d3d,sample,22*4);d3d[2]=2;d3d[6]=8;d3d[22]=0x43425844;d3d[28]=32;
    CHECK(rhi_resident_parse_packet(d3d,sizeof d3d,&packet)==RHI_OK&&packet.backend==2&&packet.code_bytes==32);
    d3d[28]=36;CHECK(rhi_resident_parse_packet(d3d,sizeof d3d,&packet)==RHI_ERROR_INVALID_ARGUMENT);
    d3d[28]=32;d3d[22]=0x07230203;CHECK(rhi_resident_parse_packet(d3d,sizeof d3d,&packet)==RHI_ERROR_INVALID_ARGUMENT);
    struct {unsigned word;uint32_t value;} cases[]={
        {0,0},{1,2},{2,99},{2,2},{3,0},{3,257},{4,0},{4,0xffffffff},{5,0},{5,9},{6,4},{6,0xffffffff},{7,1},
        {8,1},{9,2},{10,0},{10,5},{11,0},{11,0xffffffff},{12,1679},
        {15,0},{16,1},{17,0xffffffff},{18,34},{19,1632},{22,0}
    };
    for(size_t i=0;i<sizeof cases/sizeof cases[0];++i){
        memcpy(words,sample,sizeof sample);words[cases[i].word]=cases[i].value;
        memset(&packet,0xa5,sizeof packet);
        CHECK(rhi_resident_parse_packet(words,sizeof words,&packet)!=RHI_OK&&!memcmp(&packet,&zero,sizeof packet));
    }
    // Coherent but too-short writable extent, independent of size multiply.
    memcpy(words,sample,sizeof sample);words[18]=34;words[19]=34*48;
    CHECK(rhi_resident_parse_packet(words,sizeof words,&packet)==RHI_ERROR_INVALID_ARGUMENT);
    CHECK(rhi_resident_parse_packet(sample,sizeof sample-4,&packet)==RHI_ERROR_INVALID_ARGUMENT);
    CHECK(rhi_resident_parse_packet(sample,sizeof sample-1,&packet)==RHI_ERROR_INVALID_ARGUMENT);
    CHECK(rhi_resident_parse_packet((const uint32_t*)((const uint8_t*)sample+1),sizeof sample-4,&packet)==RHI_ERROR_INVALID_ARGUMENT);
    return 0;
}
int main(int argc,char**argv){
    CHECK(argc==2);setup();CHECK(!legacy_guard()&&!packet_negatives()&&!compact_abi());
    setup();const rhi_device_desc_t d={.backend=&full.core};rhi_t*r=NULL;CHECK(rhi_init(&d,&r)==RHI_OK&&r);
    rhi_resident_limits_t limits,zero={0};
    CHECK(hue_compute_resident_limits(r,&limits)==RHI_OK&&limits.max_bindings==8);
    resident.dispatch=NULL;CHECK(hue_compute_resident_limits(r,&limits)==RHI_ERROR_UNSUPPORTED&&!memcmp(&limits,&zero,sizeof zero));
    resident.dispatch=mock_dispatch;
    fail=1;CHECK(hue_compute_resident_limits(r,&limits)==RHI_ERROR_BACKEND&&!memcmp(&limits,&zero,sizeof zero));
    fail=2;CHECK(hue_compute_resident_limits(r,&limits)==RHI_ERROR_UNSUPPORTED&&!memcmp(&limits,&zero,sizeof zero));
    fail=0;
    uint32_t storage=99,pipeline=99;uint8_t input[1680]={0};
    CHECK(hue_compute_create_storage(r,3,sizeof input,input,sizeof input-1,&storage)==RHI_ERROR_INVALID_ARGUMENT&&!storage);
    CHECK(hue_compute_create_storage(r,2,sizeof input,input,sizeof input,&storage)==RHI_ERROR_INVALID_ARGUMENT&&!storage);
    CHECK(hue_compute_create_storage(r,3,sizeof input-1,NULL,0,&storage)==RHI_ERROR_INVALID_ARGUMENT&&!storage);
    fail=1;CHECK(hue_compute_create_storage(r,3,sizeof input,NULL,0,&storage)==RHI_ERROR_BACKEND&&!storage);
    fail=2;CHECK(hue_compute_create_storage(r,3,sizeof input,NULL,0,&storage)==RHI_ERROR_BACKEND&&!storage);
    fail=0;CHECK(hue_compute_create_storage(r,3,sizeof input,NULL,0,&storage)==RHI_OK&&storage==42);
    FILE*f=fopen(argv[1],"rb");CHECK(f);
    uint32_t data[2048];size_t n=fread(data,1,sizeof data,f);CHECK(!ferror(f)&&feof(f)&&n%4==0);fclose(f);
    rhi_resident_packet_t packet;CHECK(rhi_resident_parse_packet(data,n,&packet)==RHI_OK&&packet.code[0]==0x07230203);
    fail=1;CHECK(hue_compute_create_pipeline(r,data,n/4,&pipeline)==RHI_ERROR_BACKEND&&!pipeline);
    fail=2;CHECK(hue_compute_create_pipeline(r,data,n/4,&pipeline)==RHI_ERROR_BACKEND&&!pipeline);
    fail=0;CHECK(hue_compute_create_pipeline(r,data,n/4,&pipeline)==RHI_OK&&pipeline==43);
    const uint32_t good[]={41,42},alias[]={42,42},bad[]={41,0};
    CHECK(hue_compute_dispatch_buffers(r,pipeline,good,2,5)==RHI_ERROR_INVALID_STATE);
    CHECK(rhi_begin_frame(r)==RHI_OK);
    uint32_t unused=99;
    CHECK(hue_compute_create_storage(r,3,sizeof input,NULL,0,&unused)==RHI_ERROR_INVALID_STATE&&!unused);
    CHECK(hue_compute_create_pipeline(r,data,n/4,&unused)==RHI_ERROR_INVALID_STATE&&!unused);
    CHECK(hue_compute_destroy_pipeline(r,pipeline)==RHI_ERROR_INVALID_STATE);
    CHECK(rhi_destroy_buffer(r,storage)==RHI_ERROR_INVALID_STATE);
    CHECK(rhi_update_buffer(r,storage,0,input,4)==RHI_OK&&updated==1);
    CHECK(hue_compute_dispatch_buffers(r,pipeline,good,2,5)==RHI_OK);
    CHECK(hue_compute_dispatch_buffers(r,pipeline,good,2,0)==RHI_ERROR_INVALID_ARGUMENT);
    CHECK(hue_compute_dispatch_buffers(r,pipeline,good,2,65536)==RHI_ERROR_LIMIT);
    CHECK(hue_compute_dispatch_buffers(r,pipeline,bad,2,5)==RHI_ERROR_INVALID_HANDLE);
    CHECK(hue_compute_dispatch_buffers(r,pipeline,(const uint32_t*)((const uint8_t*)good+1),1,5)==RHI_ERROR_INVALID_ARGUMENT);
    CHECK(hue_compute_dispatch_buffers(r,pipeline,alias,2,5)==RHI_ERROR_INVALID_ARGUMENT);
    CHECK(hue_compute_dispatch_buffers(r,pipeline,good,1,5)==RHI_ERROR_INVALID_ARGUMENT);
    const rhi_pass_desc_t pass={0};CHECK(rhi_begin_pass(r,&pass)==RHI_OK);
    CHECK(hue_compute_dispatch_buffers(r,pipeline,good,2,5)==RHI_ERROR_INVALID_STATE);
    CHECK(rhi_end_pass(r)==RHI_OK);
    CHECK(hue_compute_dispatch_buffers(r,pipeline,good,2,5)==RHI_OK);
    CHECK(rhi_end_frame(r)==RHI_OK);
    CHECK(hue_compute_destroy_pipeline(r,pipeline)==RHI_OK&&rhi_destroy_buffer(r,storage)==RHI_OK&&destroyed==1);
    CHECK(stored==3&&dispatched==4&&calls>0);
    rhi_shutdown(r);
    puts("PASS resident v10 exact old tables, nested version gate, HCR1 bounds, explicit no-fallback and frame-only dispatch (mock)");
    return 0;
}
