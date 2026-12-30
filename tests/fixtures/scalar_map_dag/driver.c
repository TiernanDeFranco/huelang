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
typedef void(*map_fn)(void*,size_t,uint8_t);
static uint64_t eval(unsigned bits,uint64_t v,uint64_t g){switch(bits){case 8:return (v & (g|5u)) ^ 90u;case 16:return (v%32u)*(g*3u+1u)+g;case 32:return (v%256u)*(g*53u+7u)+(g*53u+7u);case 64:return ((v%1024u)^(g*UINT64_C(4294967297)))&UINT64_C(281474976710655);default:abort();}}
static int exercise_one(map_fn f,unsigned bits,size_t n){size_t pg=page(),sz=bits/8;unsigned char*base=alloc(pg);if(!base)return 1;unsigned char*ptr=base+pg-n*sz;uint64_t want[65];for(unsigned gain_i=0;gain_i<5;gain_i++){const uint8_t gains[]={0,1,127,128,255};uint8_t g=gains[gain_i];for(unsigned mode=0;mode<3;mode++){size_t count=mode==0?0:mode==1?n-1:n;ptr[-1]=0x6d;for(size_t j=0;j<n;j++){uint64_t v=UINT64_C(0xfedcba9876543210)*(j+1)+g;memcpy(ptr+j*sz,&v,sz);v=0;memcpy(&v,ptr+j*sz,sz);want[j]=j<count?eval(bits,v,g):v;}f(ptr,count,g);if(ptr[-1]!=0x6d){drop(base,pg);return 2;}for(size_t j=0;j<n;j++){uint64_t got=0;memcpy(&got,ptr+j*sz,sz);if(got!=want[j]){drop(base,pg);return 3;}}}}drop(base,pg);return 0;}
extern void run_u8_1(void*,size_t,uint8_t);
extern void run_u8_3(void*,size_t,uint8_t);
extern void run_u8_4(void*,size_t,uint8_t);
extern void run_u8_5(void*,size_t,uint8_t);
extern void run_u8_15(void*,size_t,uint8_t);
extern void run_u8_16(void*,size_t,uint8_t);
extern void run_u8_17(void*,size_t,uint8_t);
extern void run_u8_31(void*,size_t,uint8_t);
extern void run_u8_32(void*,size_t,uint8_t);
extern void run_u8_33(void*,size_t,uint8_t);
extern void run_u8_63(void*,size_t,uint8_t);
extern void run_u8_64(void*,size_t,uint8_t);
extern void run_u8_65(void*,size_t,uint8_t);
extern void run_u16_1(void*,size_t,uint8_t);
extern void run_u16_3(void*,size_t,uint8_t);
extern void run_u16_4(void*,size_t,uint8_t);
extern void run_u16_5(void*,size_t,uint8_t);
extern void run_u16_15(void*,size_t,uint8_t);
extern void run_u16_16(void*,size_t,uint8_t);
extern void run_u16_17(void*,size_t,uint8_t);
extern void run_u16_31(void*,size_t,uint8_t);
extern void run_u16_32(void*,size_t,uint8_t);
extern void run_u16_33(void*,size_t,uint8_t);
extern void run_u16_63(void*,size_t,uint8_t);
extern void run_u16_64(void*,size_t,uint8_t);
extern void run_u16_65(void*,size_t,uint8_t);
extern void run_u32_1(void*,size_t,uint8_t);
extern void run_u32_3(void*,size_t,uint8_t);
extern void run_u32_4(void*,size_t,uint8_t);
extern void run_u32_5(void*,size_t,uint8_t);
extern void run_u32_15(void*,size_t,uint8_t);
extern void run_u32_16(void*,size_t,uint8_t);
extern void run_u32_17(void*,size_t,uint8_t);
extern void run_u32_31(void*,size_t,uint8_t);
extern void run_u32_32(void*,size_t,uint8_t);
extern void run_u32_33(void*,size_t,uint8_t);
extern void run_u32_63(void*,size_t,uint8_t);
extern void run_u32_64(void*,size_t,uint8_t);
extern void run_u32_65(void*,size_t,uint8_t);
extern void run_u64_1(void*,size_t,uint8_t);
extern void run_u64_3(void*,size_t,uint8_t);
extern void run_u64_4(void*,size_t,uint8_t);
extern void run_u64_5(void*,size_t,uint8_t);
extern void run_u64_15(void*,size_t,uint8_t);
extern void run_u64_16(void*,size_t,uint8_t);
extern void run_u64_17(void*,size_t,uint8_t);
extern void run_u64_31(void*,size_t,uint8_t);
extern void run_u64_32(void*,size_t,uint8_t);
extern void run_u64_33(void*,size_t,uint8_t);
extern void run_u64_63(void*,size_t,uint8_t);
extern void run_u64_64(void*,size_t,uint8_t);
extern void run_u64_65(void*,size_t,uint8_t);
int32_t exercise(void){int status=0;
if((status=exercise_one(run_u8_1,8,1)))return 1;
if((status=exercise_one(run_u8_3,8,3)))return 2;
if((status=exercise_one(run_u8_4,8,4)))return 3;
if((status=exercise_one(run_u8_5,8,5)))return 4;
if((status=exercise_one(run_u8_15,8,15)))return 5;
if((status=exercise_one(run_u8_16,8,16)))return 6;
if((status=exercise_one(run_u8_17,8,17)))return 7;
if((status=exercise_one(run_u8_31,8,31)))return 8;
if((status=exercise_one(run_u8_32,8,32)))return 9;
if((status=exercise_one(run_u8_33,8,33)))return 10;
if((status=exercise_one(run_u8_63,8,63)))return 11;
if((status=exercise_one(run_u8_64,8,64)))return 12;
if((status=exercise_one(run_u8_65,8,65)))return 13;
if((status=exercise_one(run_u16_1,16,1)))return 14;
if((status=exercise_one(run_u16_3,16,3)))return 15;
if((status=exercise_one(run_u16_4,16,4)))return 16;
if((status=exercise_one(run_u16_5,16,5)))return 17;
if((status=exercise_one(run_u16_15,16,15)))return 18;
if((status=exercise_one(run_u16_16,16,16)))return 19;
if((status=exercise_one(run_u16_17,16,17)))return 20;
if((status=exercise_one(run_u16_31,16,31)))return 21;
if((status=exercise_one(run_u16_32,16,32)))return 22;
if((status=exercise_one(run_u16_33,16,33)))return 23;
if((status=exercise_one(run_u16_63,16,63)))return 24;
if((status=exercise_one(run_u16_64,16,64)))return 25;
if((status=exercise_one(run_u16_65,16,65)))return 26;
if((status=exercise_one(run_u32_1,32,1)))return 27;
if((status=exercise_one(run_u32_3,32,3)))return 28;
if((status=exercise_one(run_u32_4,32,4)))return 29;
if((status=exercise_one(run_u32_5,32,5)))return 30;
if((status=exercise_one(run_u32_15,32,15)))return 31;
if((status=exercise_one(run_u32_16,32,16)))return 32;
if((status=exercise_one(run_u32_17,32,17)))return 33;
if((status=exercise_one(run_u32_31,32,31)))return 34;
if((status=exercise_one(run_u32_32,32,32)))return 35;
if((status=exercise_one(run_u32_33,32,33)))return 36;
if((status=exercise_one(run_u32_63,32,63)))return 37;
if((status=exercise_one(run_u32_64,32,64)))return 38;
if((status=exercise_one(run_u32_65,32,65)))return 39;
if((status=exercise_one(run_u64_1,64,1)))return 40;
if((status=exercise_one(run_u64_3,64,3)))return 41;
if((status=exercise_one(run_u64_4,64,4)))return 42;
if((status=exercise_one(run_u64_5,64,5)))return 43;
if((status=exercise_one(run_u64_15,64,15)))return 44;
if((status=exercise_one(run_u64_16,64,16)))return 45;
if((status=exercise_one(run_u64_17,64,17)))return 46;
if((status=exercise_one(run_u64_31,64,31)))return 47;
if((status=exercise_one(run_u64_32,64,32)))return 48;
if((status=exercise_one(run_u64_33,64,33)))return 49;
if((status=exercise_one(run_u64_63,64,63)))return 50;
if((status=exercise_one(run_u64_64,64,64)))return 51;
if((status=exercise_one(run_u64_65,64,65)))return 52;
return 0;}