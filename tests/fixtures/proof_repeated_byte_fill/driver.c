#include <stdint.h>
#include <stddef.h>
#include <string.h>
#include <stdlib.h>
#ifdef _WIN32
#include <windows.h>
static size_t page(void){SYSTEM_INFO s;GetSystemInfo(&s);return s.dwPageSize;}
static unsigned char* alloc(size_t n){unsigned char*p=VirtualAlloc(NULL,2*n,MEM_COMMIT|MEM_RESERVE,PAGE_READWRITE);if(!p)return NULL;DWORD prev;if(!VirtualProtect(p+n,n,PAGE_NOACCESS,&prev)){VirtualFree(p,0,MEM_RELEASE);return NULL;}return p;}
static void drop(unsigned char*p,size_t n){(void)n;VirtualFree(p,0,MEM_RELEASE);}
#else
#include <sys/mman.h>
#include <unistd.h>
static size_t page(void){return (size_t)sysconf(_SC_PAGESIZE);}
static unsigned char*alloc(size_t n){unsigned char*p=mmap(NULL,2*n,PROT_READ|PROT_WRITE,MAP_PRIVATE|MAP_ANONYMOUS,-1,0);if(p==MAP_FAILED)return NULL;if(mprotect(p+n,n,PROT_NONE)){munmap(p,2*n);return NULL;}return p;}
static void drop(unsigned char*p,size_t n){munmap(p,2*n);}
#endif


static int test_u16(void(*f)(void*,size_t),size_t n){size_t pg=page(),sz=sizeof(uint16_t);unsigned char*base=alloc(pg);if(!base)return 1;unsigned char*p=base+pg-n*sz;uint16_t bits=UINT64_C(0xabab);for(int j=0;j<3;j++){size_t count=j==0?0:j==1?n-1:n;p[-1]=0x4d;memset(p,0x37,n*sz);f(p,count);if(p[-1]!=0x4d){drop(base,pg);return 2;}for(size_t i=0;i<n;i++){if(i<count){if(memcmp(p+i*sz,&bits,sz)){drop(base,pg);return 3;}}else for(size_t b=0;b<sz;b++)if(p[i*sz+b]!=0x37){drop(base,pg);return 4;}}}drop(base,pg);return 0;}
extern void f_u16_255(void*,size_t);
extern void f_u16_256(void*,size_t);
extern void f_u16_257(void*,size_t);
extern void f_u16_512(void*,size_t);
extern void f_u16_1025(void*,size_t);
static int test_u32(void(*f)(void*,size_t),size_t n){size_t pg=page(),sz=sizeof(uint32_t);unsigned char*base=alloc(pg);if(!base)return 1;unsigned char*p=base+pg-n*sz;uint32_t bits=UINT64_C(0x1010101);for(int j=0;j<3;j++){size_t count=j==0?0:j==1?n-1:n;p[-1]=0x4d;memset(p,0x37,n*sz);f(p,count);if(p[-1]!=0x4d){drop(base,pg);return 2;}for(size_t i=0;i<n;i++){if(i<count){if(memcmp(p+i*sz,&bits,sz)){drop(base,pg);return 3;}}else for(size_t b=0;b<sz;b++)if(p[i*sz+b]!=0x37){drop(base,pg);return 4;}}}drop(base,pg);return 0;}
extern void f_u32_127(void*,size_t);
extern void f_u32_128(void*,size_t);
extern void f_u32_129(void*,size_t);
extern void f_u32_256(void*,size_t);
extern void f_u32_513(void*,size_t);
static int test_u64(void(*f)(void*,size_t),size_t n){size_t pg=page(),sz=sizeof(uint64_t);unsigned char*base=alloc(pg);if(!base)return 1;unsigned char*p=base+pg-n*sz;uint64_t bits=UINT64_C(0xffffffffffffffff);for(int j=0;j<3;j++){size_t count=j==0?0:j==1?n-1:n;p[-1]=0x4d;memset(p,0x37,n*sz);f(p,count);if(p[-1]!=0x4d){drop(base,pg);return 2;}for(size_t i=0;i<n;i++){if(i<count){if(memcmp(p+i*sz,&bits,sz)){drop(base,pg);return 3;}}else for(size_t b=0;b<sz;b++)if(p[i*sz+b]!=0x37){drop(base,pg);return 4;}}}drop(base,pg);return 0;}
extern void f_u64_63(void*,size_t);
extern void f_u64_64(void*,size_t);
extern void f_u64_65(void*,size_t);
extern void f_u64_128(void*,size_t);
extern void f_u64_257(void*,size_t);
static int test_i16(void(*f)(void*,size_t),size_t n){size_t pg=page(),sz=sizeof(int16_t);unsigned char*base=alloc(pg);if(!base)return 1;unsigned char*p=base+pg-n*sz;uint16_t bits=UINT64_C(0xffff);for(int j=0;j<3;j++){size_t count=j==0?0:j==1?n-1:n;p[-1]=0x4d;memset(p,0x37,n*sz);f(p,count);if(p[-1]!=0x4d){drop(base,pg);return 2;}for(size_t i=0;i<n;i++){if(i<count){if(memcmp(p+i*sz,&bits,sz)){drop(base,pg);return 3;}}else for(size_t b=0;b<sz;b++)if(p[i*sz+b]!=0x37){drop(base,pg);return 4;}}}drop(base,pg);return 0;}
extern void f_i16_255(void*,size_t);
extern void f_i16_256(void*,size_t);
extern void f_i16_257(void*,size_t);
extern void f_i16_512(void*,size_t);
extern void f_i16_1025(void*,size_t);
static int test_i32(void(*f)(void*,size_t),size_t n){size_t pg=page(),sz=sizeof(int32_t);unsigned char*base=alloc(pg);if(!base)return 1;unsigned char*p=base+pg-n*sz;uint32_t bits=UINT64_C(0x7f7f7f7f);for(int j=0;j<3;j++){size_t count=j==0?0:j==1?n-1:n;p[-1]=0x4d;memset(p,0x37,n*sz);f(p,count);if(p[-1]!=0x4d){drop(base,pg);return 2;}for(size_t i=0;i<n;i++){if(i<count){if(memcmp(p+i*sz,&bits,sz)){drop(base,pg);return 3;}}else for(size_t b=0;b<sz;b++)if(p[i*sz+b]!=0x37){drop(base,pg);return 4;}}}drop(base,pg);return 0;}
extern void f_i32_127(void*,size_t);
extern void f_i32_128(void*,size_t);
extern void f_i32_129(void*,size_t);
extern void f_i32_256(void*,size_t);
extern void f_i32_513(void*,size_t);
static int test_i64(void(*f)(void*,size_t),size_t n){size_t pg=page(),sz=sizeof(int64_t);unsigned char*base=alloc(pg);if(!base)return 1;unsigned char*p=base+pg-n*sz;uint64_t bits=UINT64_C(0xffffffffffffffff);for(int j=0;j<3;j++){size_t count=j==0?0:j==1?n-1:n;p[-1]=0x4d;memset(p,0x37,n*sz);f(p,count);if(p[-1]!=0x4d){drop(base,pg);return 2;}for(size_t i=0;i<n;i++){if(i<count){if(memcmp(p+i*sz,&bits,sz)){drop(base,pg);return 3;}}else for(size_t b=0;b<sz;b++)if(p[i*sz+b]!=0x37){drop(base,pg);return 4;}}}drop(base,pg);return 0;}
extern void f_i64_63(void*,size_t);
extern void f_i64_64(void*,size_t);
extern void f_i64_65(void*,size_t);
extern void f_i64_128(void*,size_t);
extern void f_i64_257(void*,size_t);
static int test_u64mixed(void(*f)(void*,size_t),size_t n){size_t pg=page(),sz=sizeof(uint64_t);unsigned char*base=alloc(pg);if(!base)return 1;unsigned char*p=base+pg-n*sz;uint64_t bits=UINT64_C(0x1122334455667788);for(int j=0;j<3;j++){size_t count=j==0?0:j==1?n-1:n;p[-1]=0x4d;memset(p,0x37,n*sz);f(p,count);if(p[-1]!=0x4d){drop(base,pg);return 2;}for(size_t i=0;i<n;i++){if(i<count){if(memcmp(p+i*sz,&bits,sz)){drop(base,pg);return 3;}}else for(size_t b=0;b<sz;b++)if(p[i*sz+b]!=0x37){drop(base,pg);return 4;}}}drop(base,pg);return 0;}
extern void f_u64mixed_63(void*,size_t);
extern void f_u64mixed_64(void*,size_t);
extern void f_u64mixed_65(void*,size_t);
extern void f_u64mixed_128(void*,size_t);
extern void f_u64mixed_257(void*,size_t);
static int test_u64zero(void(*f)(void*,size_t),size_t n){size_t pg=page(),sz=sizeof(uint64_t);unsigned char*base=alloc(pg);if(!base)return 1;unsigned char*p=base+pg-n*sz;uint64_t bits=UINT64_C(0x0);for(int j=0;j<3;j++){size_t count=j==0?0:j==1?n-1:n;p[-1]=0x4d;memset(p,0x37,n*sz);f(p,count);if(p[-1]!=0x4d){drop(base,pg);return 2;}for(size_t i=0;i<n;i++){if(i<count){if(memcmp(p+i*sz,&bits,sz)){drop(base,pg);return 3;}}else for(size_t b=0;b<sz;b++)if(p[i*sz+b]!=0x37){drop(base,pg);return 4;}}}drop(base,pg);return 0;}
extern void f_u64zero_63(void*,size_t);
extern void f_u64zero_64(void*,size_t);
extern void f_u64zero_65(void*,size_t);
extern void f_u64zero_128(void*,size_t);
extern void f_u64zero_257(void*,size_t);
static int test_u16mixed(void(*f)(void*,size_t),size_t n){size_t pg=page(),sz=sizeof(uint16_t);unsigned char*base=alloc(pg);if(!base)return 1;unsigned char*p=base+pg-n*sz;uint16_t bits=UINT64_C(0x102);for(int j=0;j<3;j++){size_t count=j==0?0:j==1?n-1:n;p[-1]=0x4d;memset(p,0x37,n*sz);f(p,count);if(p[-1]!=0x4d){drop(base,pg);return 2;}for(size_t i=0;i<n;i++){if(i<count){if(memcmp(p+i*sz,&bits,sz)){drop(base,pg);return 3;}}else for(size_t b=0;b<sz;b++)if(p[i*sz+b]!=0x37){drop(base,pg);return 4;}}}drop(base,pg);return 0;}
extern void f_u16mixed_255(void*,size_t);
extern void f_u16mixed_256(void*,size_t);
extern void f_u16mixed_257(void*,size_t);
extern void f_u16mixed_512(void*,size_t);
extern void f_u16mixed_1025(void*,size_t);
int32_t run_tests(void){
if(test_u16(f_u16_255,255))return 1;
if(test_u16(f_u16_256,256))return 1;
if(test_u16(f_u16_257,257))return 1;
if(test_u16(f_u16_512,512))return 1;
if(test_u16(f_u16_1025,1025))return 1;
if(test_u32(f_u32_127,127))return 1;
if(test_u32(f_u32_128,128))return 1;
if(test_u32(f_u32_129,129))return 1;
if(test_u32(f_u32_256,256))return 1;
if(test_u32(f_u32_513,513))return 1;
if(test_u64(f_u64_63,63))return 1;
if(test_u64(f_u64_64,64))return 1;
if(test_u64(f_u64_65,65))return 1;
if(test_u64(f_u64_128,128))return 1;
if(test_u64(f_u64_257,257))return 1;
if(test_i16(f_i16_255,255))return 1;
if(test_i16(f_i16_256,256))return 1;
if(test_i16(f_i16_257,257))return 1;
if(test_i16(f_i16_512,512))return 1;
if(test_i16(f_i16_1025,1025))return 1;
if(test_i32(f_i32_127,127))return 1;
if(test_i32(f_i32_128,128))return 1;
if(test_i32(f_i32_129,129))return 1;
if(test_i32(f_i32_256,256))return 1;
if(test_i32(f_i32_513,513))return 1;
if(test_i64(f_i64_63,63))return 1;
if(test_i64(f_i64_64,64))return 1;
if(test_i64(f_i64_65,65))return 1;
if(test_i64(f_i64_128,128))return 1;
if(test_i64(f_i64_257,257))return 1;
if(test_u64mixed(f_u64mixed_63,63))return 1;
if(test_u64mixed(f_u64mixed_64,64))return 1;
if(test_u64mixed(f_u64mixed_65,65))return 1;
if(test_u64mixed(f_u64mixed_128,128))return 1;
if(test_u64mixed(f_u64mixed_257,257))return 1;
if(test_u64zero(f_u64zero_63,63))return 1;
if(test_u64zero(f_u64zero_64,64))return 1;
if(test_u64zero(f_u64zero_65,65))return 1;
if(test_u64zero(f_u64zero_128,128))return 1;
if(test_u64zero(f_u64zero_257,257))return 1;
if(test_u16mixed(f_u16mixed_255,255))return 1;
if(test_u16mixed(f_u16mixed_256,256))return 1;
if(test_u16mixed(f_u16mixed_257,257))return 1;
if(test_u16mixed(f_u16mixed_512,512))return 1;
if(test_u16mixed(f_u16mixed_1025,1025))return 1;
return 0;}
