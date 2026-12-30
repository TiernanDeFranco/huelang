#include "data_stack_region.h"
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#if defined(_WIN32) && !defined(HUE_DATA_STACK_FREESTANDING)
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#endif
#define CHECK(C) do{if(!(C)){fprintf(stderr,"failure %d: %s\n",__LINE__,#C);return 1;}}while(0)

#if defined(_WIN32) && !defined(HUE_DATA_STACK_FREESTANDING)
static volatile LONG arrived, done;
static DWORD WINAPI region_worker(LPVOID arg) {
    uint64_t id=(uint64_t)(uintptr_t)arg;
    for(unsigned i=0;i<100;++i){
        hue_data_stack_region r={0};
        uint64_t *p=hue_ds_begin(&r);
        CHECK(hue_ds_prefix(&r,sizeof(*p)));
        *p=id;
        if(i==0){
            InterlockedIncrement(&arrived);
            while(InterlockedCompareExchange(&arrived,0,0)<8)Sleep(0);
        }
        CHECK(*p==id);
        hue_ds_end(&r);
    }
    InterlockedIncrement(&done);
    return 0;
}
static int concurrent_cache(void){
    HANDLE threads[8];
    for(uintptr_t i=0;i<8;++i){
        threads[i]=CreateThread(NULL,0,region_worker,(void*)(i+1),0,NULL);
        CHECK(threads[i]);
    }
    CHECK(WaitForMultipleObjects(8,threads,TRUE,10000)==WAIT_OBJECT_0);
    for(unsigned i=0;i<8;++i){
        DWORD result;CHECK(GetExitCodeThread(threads[i],&result)&&result==0);
        CHECK(CloseHandle(threads[i]));
    }
    CHECK(done==8);
    hue_ds_trim_test_cache();
    return 0;
}
#endif

static int fixed(void){
    uint64_t backing[16]={0};
    hue_data_stack_region r={0};void *out=NULL;
    CHECK(hue_ds_open_fixed(&r,backing,sizeof backing));
    CHECK(hue_ds_append(&r,1,1,&out));*(uint8_t*)out=42;
    CHECK(hue_ds_append(&r,8,8,&out));CHECK(((uintptr_t)out&7u)==0);
    *(uint64_t*)out=99;CHECK(((uint8_t*)backing)[0]==42);
    const size_t used=r.used;
    CHECK(!hue_ds_append(&r,SIZE_MAX,8,&out)&&!out&&r.used==used);
    CHECK(!hue_ds_append(&r,1,3,&out)&&!out&&r.used==used);
    CHECK(!hue_ds_rewind(&r,used+1)&&r.used==used);
    CHECK(hue_ds_rewind(&r,1));
    CHECK(hue_ds_append(&r,8,8,&out)&&*(uint64_t*)out==99);
    CHECK(hue_ds_close(&r)&&!r.mode&&!r.base);
    CHECK(!hue_ds_append(&r,1,1,&out)&&!out);
    return 0;
}
#if !defined(HUE_DATA_STACK_FREESTANDING)
static int virtual_stack(void){
    hue_data_stack_region a={0},b={0};void *out=NULL;
    CHECK(hue_ds_open_virtual(&a,HUE_DATA_STACK_DEFAULT_BYTES));
    CHECK(a.committed==0&&a.used==0&&a.capacity==HUE_DATA_STACK_DEFAULT_BYTES);
#if defined(_WIN32)
    MEMORY_BASIC_INFORMATION q;
    CHECK(VirtualQuery(a.base,&q,sizeof q)==sizeof q&&q.State==MEM_RESERVE);
#endif
    CHECK(hue_ds_append(&a,1,1,&out));
    uint8_t *first=out;*first=42;
    CHECK(a.committed==a.page_size);
    CHECK(hue_ds_open_virtual(&b,HUE_DATA_STACK_DEFAULT_BYTES));
    CHECK(a.base!=b.base&&b.committed==0);
    for(size_t i=0;i<100000;i++){
        CHECK(hue_ds_append(&a,1,1,&out));*(uint8_t*)out=(uint8_t)i;
    }
    CHECK(a.base==first&&*first==42&&a.used==100001);
    CHECK(a.committed>=a.used&&a.committed<a.used+a.page_size);
    CHECK(hue_ds_append(&b,4,4,&out));*(uint32_t*)out=123;
    const size_t used=a.used,committed=a.committed;
    CHECK(!hue_ds_append(&a,SIZE_MAX,1,&out)&&!out&&a.used==used&&a.committed==committed);
    CHECK(!hue_ds_append(&a,a.capacity-used+1,1,&out)&&!out&&a.used==used&&a.committed==committed);
    CHECK(hue_ds_rewind(&a,1)&&a.used==1&&a.committed==committed&&*first==42);
    CHECK(hue_ds_append(&a,1,1,&out)&&out==first+1);
    *(uint8_t*)out=17;CHECK(*first==42);
    CHECK(hue_ds_close(&a)&&!a.base&&a.mode==0);
    CHECK(*(uint32_t*)b.base==123);
    CHECK(hue_ds_close(&b));
    hue_data_stack_region tiny={0};
    CHECK(hue_ds_open_virtual(&tiny,65));
    CHECK(hue_ds_append(&tiny,65,1,&out)&&tiny.used==65);
    CHECK(!hue_ds_append(&tiny,1,1,&out)&&!out&&tiny.used==65);
#if defined(_WIN32)
    CHECK(VirtualQuery(tiny.base+tiny.reserved-tiny.page_size,&q,sizeof q)==sizeof q&&q.State==MEM_RESERVE);
#endif
    CHECK(hue_ds_close(&tiny));
    // Same protocol the C and Cranelift backends now emit.
    hue_data_stack_region compiled={0};
    uintptr_t cached_address=0;
    for(unsigned i=0;i<5;++i){
        uint8_t *p=hue_ds_begin(&compiled);
        CHECK(p && compiled.used==0);
# if defined(_WIN32)
        if(i==0) { CHECK(compiled.committed==0); cached_address=(uintptr_t)p; }
        else { CHECK((uintptr_t)p==cached_address && compiled.committed==compiled.page_size*2); }
# else
        CHECK(compiled.committed==0);
# endif
        CHECK(hue_ds_prefix(&compiled,1));
        p[0]=42;
        size_t first_page=compiled.page_size;
        CHECK(hue_ds_prefix(&compiled,first_page+1));
        p[first_page]=7;
        CHECK(p[0]==42 && compiled.used==0 && compiled.committed==first_page*2);
        CHECK(!hue_ds_prefix(&compiled,compiled.capacity+1));
        CHECK(compiled.committed==first_page*2 && p[first_page]==7);
# if defined(_WIN32)
        CHECK((uintptr_t)p==cached_address);
# endif
        hue_ds_end(&compiled);
        CHECK(!compiled.base && !compiled.mode);
    }
# if defined(_WIN32)
    hue_data_stack_region left={0},right={0};
    void *p=hue_ds_begin(&left), *other=hue_ds_begin(&right);
    CHECK(p== (void*)cached_address && p!=other);
    hue_ds_fill_u8(&left,0,70000,42);
    CHECK(left.committed>=70000 && left.used==0);
    for(size_t i=0;i<70000;++i)CHECK(left.base[i]==42);
    hue_ds_fill_u8(&left,70000,16,7);
    CHECK(left.base[69999]==42 && left.base[70000]==7 && left.base[70015]==7);
    hue_ds_end(&right);hue_ds_end(&left);
    hue_ds_trim_test_cache();
    CHECK(VirtualQuery((void*)cached_address,&q,sizeof q)==sizeof q && q.State==MEM_FREE);
    hue_data_stack_region heavy={0};
    uintptr_t heavy_address=(uintptr_t)hue_ds_begin(&heavy);
    CHECK(hue_ds_prefix(&heavy,9u*1024u*1024u));
    hue_ds_end(&heavy);
    CHECK(VirtualQuery((void*)heavy_address,&q,sizeof q)==sizeof q && q.State==MEM_FREE);
    CHECK(concurrent_cache()==0);
# endif
    return 0;
}
#endif
int main(void){
    CHECK(fixed()==0);
#if defined(HUE_DATA_STACK_FREESTANDING)
    hue_data_stack_region r={0};CHECK(!hue_ds_open_virtual(&r,4096));CHECK(!r.mode);
#else
    CHECK(virtual_stack()==0);
#endif
    puts("PASS data-stack region provider");return 0;
}
