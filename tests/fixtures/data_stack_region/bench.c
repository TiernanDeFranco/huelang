#include <windows.h>
#include <stdint.h>
#include <stdlib.h>
#include <stdio.h>
#include <stddef.h>
#include <string.h>
#include "data_stack_region.h"
#define NOINLINE __attribute__((noinline))
static volatile uint64_t sink;
static void *(*volatile bulk_memset)(void *,int,size_t)=memset;
static NOINLINE uint64_t fill_fixed(uint8_t *p,size_t n,uint64_t seed){
    volatile uint8_t *v=p;
    for(size_t i=0;i<n;i++)v[i]=(uint8_t)(i+seed);
    return v[n-1]+v[0];
}
static NOINLINE uint64_t fill_vm(hue_data_stack_region *r,size_t n,uint64_t seed){
    volatile uint8_t *v=r->base;
    for(size_t i=0;i<n;i++){
        if(i+1>r->committed && !hue_ds_prefix(r,i+1))abort();
        v[i]=(uint8_t)(i+seed);
    }
    return v[n-1]+v[0];
}
static NOINLINE uint64_t small_fixed(uint64_t seed){uint8_t b[64];return fill_fixed(b,64,seed);}
static NOINLINE uint64_t small_heap(uint64_t seed){uint8_t *b=malloc(64);if(!b)abort();uint64_t s=fill_fixed(b,64,seed);free(b);return s;}
static NOINLINE uint64_t small_vm(uint64_t seed){hue_data_stack_region r={0};hue_ds_begin(&r);uint64_t s=fill_vm(&r,64,seed);hue_ds_end(&r);return s;}
static NOINLINE uint64_t large_fixed(uint64_t seed){static uint8_t b[65536];return fill_fixed(b,sizeof b,seed);}
static NOINLINE uint64_t large_heap(uint64_t seed){uint8_t *b=malloc(65536);if(!b)abort();uint64_t s=fill_fixed(b,65536,seed);free(b);return s;}
static NOINLINE uint64_t large_vm(uint64_t seed){hue_data_stack_region r={0};hue_ds_begin(&r);uint64_t s=fill_vm(&r,65536,seed);hue_ds_end(&r);return s;}
static NOINLINE uint64_t large_vm_hoisted(uint64_t seed){
    hue_data_stack_region r={0};hue_ds_begin(&r);
    if(!hue_ds_prefix(&r,65536))abort();
    uint64_t total=fill_fixed(r.base,65536,seed);
    hue_ds_end(&r);return total;
}
static NOINLINE uint64_t large_bulk_fixed(uint64_t seed){static uint8_t b[65536];bulk_memset(b,(uint8_t)seed,sizeof b);return ((volatile uint8_t*)b)[0]+((volatile uint8_t*)b)[65535];}
static NOINLINE uint64_t large_bulk_heap(uint64_t seed){uint8_t *b=malloc(65536);if(!b)abort();bulk_memset(b,(uint8_t)seed,65536);uint64_t s=((volatile uint8_t*)b)[0]+((volatile uint8_t*)b)[65535];free(b);return s;}
static NOINLINE uint64_t large_bulk_vm(uint64_t seed){hue_data_stack_region r={0};hue_ds_begin(&r);hue_ds_fill_u8(&r,0,65536,seed);volatile uint8_t *b=r.base;uint64_t s=b[0]+b[65535];hue_ds_end(&r);return s;}
static NOINLINE uint64_t large_growing_heap(uint64_t seed){
    uint8_t *p=0;size_t cap=0;
    for(size_t i=0;i<65536;i++){
        if(i==cap){cap=cap?cap*2:64;uint8_t *next=realloc(p,cap);if(!next)abort();p=next;}
        ((volatile uint8_t*)p)[i]=(uint8_t)(i+seed);
    }
    uint64_t s=p[0]+p[65535];free(p);return s;
}
static double bench(uint64_t (*f)(uint64_t),unsigned n){
  LARGE_INTEGER a,b,frequency; QueryPerformanceFrequency(&frequency);
  for(unsigned i=0;i<10;i++)sink+=f(i);
  QueryPerformanceCounter(&a);for(unsigned i=0;i<n;i++)sink+=f(i);QueryPerformanceCounter(&b);
  return (double)(b.QuadPart-a.QuadPart)*1e9/frequency.QuadPart/n;
}
int main(void){
    for(int r=0;r<5;r++)printf("small64 ns %.2f %.2f %.2f\n",bench(small_fixed,100000),bench(small_heap,100000),bench(small_vm,10000));
    for(int r=0;r<5;r++)printf("large64KiB ns %.2f %.2f %.2f %.2f\n",bench(large_fixed,3000),bench(large_heap,3000),bench(large_vm,3000),bench(large_growing_heap,3000));
    for(int r=0;r<5;r++)printf("varying64KiB ns %.2f %.2f %.2f\n",bench(large_fixed,3000),bench(large_heap,3000),bench(large_vm_hoisted,3000));
    for(int r=0;r<5;r++)printf("bulk64KiB ns %.2f %.2f %.2f\n",bench(large_bulk_fixed,10000),bench(large_bulk_heap,10000),bench(large_bulk_vm,10000));
    static uint8_t buf[65536];uint8_t* heap=malloc(sizeof buf);
    hue_data_stack_region vm={0};hue_ds_begin(&vm);if(!hue_ds_prefix(&vm,sizeof buf))abort();
    LARGE_INTEGER a,b,f;QueryPerformanceFrequency(&f);for(int r=0;r<5;r++){
        QueryPerformanceCounter(&a);for(int i=0;i<3000;i++)sink+=fill_fixed(buf,sizeof buf,i);QueryPerformanceCounter(&b);double fixed=(double)(b.QuadPart-a.QuadPart)*1e9/f.QuadPart/3000;
        QueryPerformanceCounter(&a);for(int i=0;i<3000;i++)sink+=fill_fixed(heap,sizeof buf,i);QueryPerformanceCounter(&b);double hp=(double)(b.QuadPart-a.QuadPart)*1e9/f.QuadPart/3000;
        QueryPerformanceCounter(&a);for(int i=0;i<3000;i++)sink+=fill_vm(&vm,sizeof buf,i);QueryPerformanceCounter(&b);double vs=(double)(b.QuadPart-a.QuadPart)*1e9/f.QuadPart/3000;
        printf("resident64KiB ns %.2f %.2f %.2f\n",fixed,hp,vs);
    }
    hue_ds_end(&vm);free(heap);return sink==42;
}
