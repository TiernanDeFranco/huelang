/* Enable the platform's anonymous mapping spelling in strict C mode. */
#if !defined(HUE_DATA_STACK_FREESTANDING) && defined(__linux__) && !defined(_DEFAULT_SOURCE)
#define _DEFAULT_SOURCE 1
#endif
#if !defined(HUE_DATA_STACK_FREESTANDING) && defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE 1
#endif
#include "data_stack_region.h"
#include <limits.h>
#if !defined(HUE_DATA_STACK_FREESTANDING)
# if defined(_WIN32)
#  define WIN32_LEAN_AND_MEAN
#  include <windows.h>
# elif defined(__unix__) || defined(__APPLE__)
#  include <sys/mman.h>
#  include <unistd.h>
# endif
#endif

#if !defined(HUE_DATA_STACK_FREESTANDING) && (defined(_WIN32)||defined(__unix__)||defined(__APPLE__))
static bool hue_ds_round(size_t n, size_t page, size_t *out) {
    if (!page) return false;
    size_t tail=n%page;
    size_t extra=tail?page-tail:0;
    if (n>SIZE_MAX-extra) return false;
    *out=n+extra;
    return true;
}
#endif

/* Assign fields explicitly so debug/freestanding builds never need libc
   memcpy or memset just to initialize the compiler-private descriptor. */
static void hue_ds_set(hue_data_stack_region *r,uint8_t *base,size_t cap,size_t committed,
                       size_t used,size_t reserved,size_t page,unsigned mode) {
    r->base=base;
    r->capacity=cap;
    r->committed=committed;
    r->used=used;
    r->reserved=reserved;
    r->page_size=page;
    r->mode=mode;
}

bool hue_ds_open_fixed(hue_data_stack_region *r, void *backing, size_t n) {
    if (!r || r->mode || !backing || !n || n>PTRDIFF_MAX) return false;
    hue_ds_set(r,(uint8_t*)backing,n,n,0,n,0,HUE_DATA_STACK_FIXED);
    return true;
}

bool hue_ds_open_virtual(hue_data_stack_region *r,uint64_t bytes) {
    if(!r || r->mode || !bytes || bytes>PTRDIFF_MAX || bytes>SIZE_MAX) return false;
#if defined(HUE_DATA_STACK_FREESTANDING) || !(defined(_WIN32)||defined(__unix__)||defined(__APPLE__))
    return false;
#else
    size_t page=0, usable=0, total=0, n=(size_t)bytes;
# if defined(_WIN32)
    SYSTEM_INFO info;
    GetSystemInfo(&info);
    page=(size_t)info.dwPageSize;
# else
    long m=sysconf(_SC_PAGESIZE);
    if(m<=0)return false;
    page=(size_t)m;
# endif
    if(!hue_ds_round(n,page,&usable)||usable>SIZE_MAX-page)return false;
    total=usable+page; /* final reserved inaccessible guard page */
# if defined(_WIN32)
    uint8_t *base=(uint8_t*)VirtualAlloc(NULL,total,MEM_RESERVE,PAGE_NOACCESS);
    if(!base)return false;
# else
#  if defined(MAP_ANONYMOUS)
    void *mapped=mmap(NULL,total,PROT_NONE,MAP_PRIVATE|MAP_ANONYMOUS,-1,0);
#  else
    void *mapped=mmap(NULL,total,PROT_NONE,MAP_PRIVATE|MAP_ANON,-1,0);
#  endif
    if(mapped==MAP_FAILED)return false;
    uint8_t *base=(uint8_t*)mapped;
# endif
    hue_ds_set(r,base,n,0,0,total,page,HUE_DATA_STACK_VIRTUAL);
    return true;
#endif
}

static bool hue_ds_commit(hue_data_stack_region *r,size_t required) {
    if(required<=r->committed)return true;
    if(r->mode!=HUE_DATA_STACK_VIRTUAL)return false;
#if defined(HUE_DATA_STACK_FREESTANDING) || !(defined(_WIN32)||defined(__unix__)||defined(__APPLE__))
    return false;
#else
    size_t next;
    if(!hue_ds_round(required,r->page_size,&next)
        || next>r->reserved-r->page_size || next<r->committed)return false;
    size_t delta=next-r->committed;
# if defined(_WIN32)
    if(!VirtualAlloc(r->base+r->committed,delta,MEM_COMMIT,PAGE_READWRITE))return false;
# else
    if(mprotect(r->base+r->committed,delta,PROT_READ|PROT_WRITE)!=0)return false;
# endif
    r->committed=next;
    return true;
#endif
}

bool hue_ds_append(hue_data_stack_region *r,size_t bytes,size_t alignment,void **out) {
    if(!out)return false;
    *out=NULL;
    if(!r || !r->mode || !r->base || !bytes || !alignment
        || (alignment&(alignment-1)) || r->used>r->capacity)return false;
    /* Alignment is relative to the actual backing address. The calculation is
       valid for fixed arrays as well as page-aligned virtual reservations. */
    uintptr_t base=(uintptr_t)r->base;
    if(r->used>UINTPTR_MAX-base)return false;
    size_t misalignment=(size_t)((base+r->used)&(alignment-1));
    size_t padding=misalignment?alignment-misalignment:0;
    size_t room=r->capacity-r->used;
    if(padding>room || bytes>room-padding)return false;
    size_t start=r->used+padding;
    size_t end=start+bytes;
    if(!hue_ds_commit(r,end))return false;
    *out=r->base+start;
    r->used=end;
    return true;
}

bool hue_ds_rewind(hue_data_stack_region *r,size_t mark) {
    if(!r || !r->mode || mark>r->used)return false;
    r->used=mark;
    return true;
}

bool hue_ds_close(hue_data_stack_region *r) {
    if(!r || !r->mode)return false;
    if(r->mode==HUE_DATA_STACK_VIRTUAL){
#if defined(HUE_DATA_STACK_FREESTANDING) || !(defined(_WIN32)||defined(__unix__)||defined(__APPLE__))
        return false;
#elif defined(_WIN32)
        if(!VirtualFree(r->base,0,MEM_RELEASE))return false;
#else
        if(munmap(r->base,r->reserved)!=0)return false;
#endif
    }else if(r->mode!=HUE_DATA_STACK_FIXED){return false;}
    hue_ds_set(r,NULL,0,0,0,0,0,0);
    return true;
}

_Static_assert(sizeof(hue_data_stack_region)==56 && _Alignof(hue_data_stack_region)==8
               && offsetof(hue_data_stack_region, committed)==16,
               "compiler data-stack descriptor layout");
/* A bounded reusable idle-region cache. Each slot transfers ownership under
   its own lock, rather than letting two live arrays share a backing. Prefer a
   thread-affine slot but allow another slot on contention. No TLS allocation,
   heap allocation, or thread-exit destructor is needed. The OS reclaims any
   idle mappings at process exit; large committed mappings are not cached. */
#if defined(_WIN32) && !defined(HUE_DATA_STACK_FREESTANDING)
#define HUE_DS_CACHE_COUNT 4u
#define HUE_DS_CACHE_MAX_COMMITTED (8u * 1024u * 1024u)
static struct hue_ds_idle_slot {
    volatile LONG busy;
    hue_data_stack_region region;
} hue_ds_cache[HUE_DS_CACHE_COUNT];
static unsigned hue_ds_preferred_slot(void) {
    return ((unsigned)GetCurrentThreadId() >> 2) % HUE_DS_CACHE_COUNT;
}
static bool hue_ds_lock(unsigned slot) {
    return InterlockedCompareExchange(&hue_ds_cache[slot].busy,1,0)==0;
}
static void hue_ds_unlock(unsigned slot) {
    InterlockedExchange(&hue_ds_cache[slot].busy,0);
}
#endif
void *hue_ds_begin(hue_data_stack_region *r) {
    if (!r || r->mode) __builtin_trap();
#if defined(_WIN32) && !defined(HUE_DATA_STACK_FREESTANDING)
    unsigned preferred=hue_ds_preferred_slot();
    for(unsigned i=0;i<HUE_DS_CACHE_COUNT;++i) {
        unsigned n=(preferred+i)%HUE_DS_CACHE_COUNT;
        if(!hue_ds_lock(n))continue;
        hue_data_stack_region *cached=&hue_ds_cache[n].region;
        if(cached->mode) {
            hue_ds_set(r,cached->base,cached->capacity,cached->committed,0,cached->reserved,cached->page_size,cached->mode);
            hue_ds_set(cached,NULL,0,0,0,0,0,0);
            hue_ds_unlock(n);
            return r->base;
        }
        hue_ds_unlock(n);
    }
#endif
    if (!hue_ds_open_virtual(r,HUE_DATA_STACK_DEFAULT_BYTES)) __builtin_trap();
    return r->base;
}
uint64_t hue_ds_prefix(hue_data_stack_region *r,uint64_t bytes) {
    if (!r || !r->mode || bytes>r->capacity || !hue_ds_commit(r,(size_t)bytes)) return 0;
    // Compiled arrays own their logical length in the typed header. This
    // prefix operation commits pages only; append/rewind use a distinct mode
    // of consumption and must not be mixed with the compiled array protocol.
    return 1;
}
void hue_ds_fill_u8(hue_data_stack_region *r,uint64_t offset,uint64_t count,uint64_t value) {
    if(!r || !r->mode || offset>r->capacity || count>r->capacity-offset) __builtin_trap();
    if(!count)return;
    if(offset+count>r->committed && !hue_ds_prefix(r,offset+count)) __builtin_trap();
#if defined(HUE_DATA_STACK_FREESTANDING)
    for(uint64_t i=0;i<count;++i) r->base[offset+i]=(uint8_t)value;
#else
    __builtin_memset(r->base+offset,(uint8_t)value,(size_t)count);
#endif
}
void hue_ds_end(hue_data_stack_region *r) {
    if(!r->mode)return;
#if defined(_WIN32) && !defined(HUE_DATA_STACK_FREESTANDING)
    if(r->mode==HUE_DATA_STACK_VIRTUAL && r->capacity==HUE_DATA_STACK_DEFAULT_BYTES
       && r->committed<=HUE_DS_CACHE_MAX_COMMITTED) {
        unsigned preferred=hue_ds_preferred_slot();
        for(unsigned i=0;i<HUE_DS_CACHE_COUNT;++i) {
            unsigned n=(preferred+i)%HUE_DS_CACHE_COUNT;
            if(!hue_ds_lock(n))continue;
            hue_data_stack_region *cached=&hue_ds_cache[n].region;
            if(!cached->mode) {
                hue_ds_set(cached,r->base,r->capacity,r->committed,0,r->reserved,r->page_size,r->mode);
                hue_ds_set(r,NULL,0,0,0,0,0,0);
                hue_ds_unlock(n);
                return;
            }
            hue_ds_unlock(n);
        }
    }
#endif
    if(!hue_ds_close(r)) __builtin_trap();
}

#if defined(HUE_DATA_STACK_TESTING)
void hue_ds_trim_test_cache(void) {
#if defined(_WIN32) && !defined(HUE_DATA_STACK_FREESTANDING)
    for(unsigned n=0;n<HUE_DS_CACHE_COUNT;++n){
        if(!hue_ds_lock(n))__builtin_trap();
        if(hue_ds_cache[n].region.mode && !hue_ds_close(&hue_ds_cache[n].region))__builtin_trap();
        hue_ds_unlock(n);
    }
#endif
}
#endif
