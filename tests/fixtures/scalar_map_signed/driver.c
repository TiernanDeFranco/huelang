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

typedef void(*map_fn)(void*,size_t,int8_t);
static uint64_t eval(unsigned bits,uint64_t raw,int8_t g){switch(bits){case 8:{int8_t x;uint8_t r=(uint8_t)raw;memcpy(&x,&r,sizeof x);int8_t z=x/4+x%4+g%4;memcpy(&r,&z,sizeof z);return r;}case 16:{int16_t x;uint16_t r=(uint16_t)raw;memcpy(&x,&r,sizeof x);int16_t z=x/4+x%4+g%4;memcpy(&r,&z,sizeof z);return r;}case 32:{int32_t x;uint32_t r=(uint32_t)raw;memcpy(&x,&r,sizeof x);int32_t z=x/4+x%4+g%4;memcpy(&r,&z,sizeof z);return r;}case 64:{int64_t x;uint64_t r=(uint64_t)raw;memcpy(&x,&r,sizeof x);int64_t z=x/4+x%4+g%4;memcpy(&r,&z,sizeof z);return r;}default:abort();}}
static int exercise_one(map_fn f,unsigned bits,size_t n){size_t pg=page(),sz=bits/8;unsigned char*base=alloc(pg);if(!base)return 1;unsigned char*ptr=base+pg-n*sz;uint64_t want[65];uint64_t top=UINT64_C(1)<<(bits-1),mask=bits==64?UINT64_MAX:((UINT64_C(1)<<bits)-1);uint64_t edges[]={top,top-1,mask,0,1,3,4,mask-2,mask-3,0xfedcba9876543210ull};for(unsigned gain_i=0;gain_i<5;gain_i++){const int8_t gains[]={INT8_MIN,-7,0,7,INT8_MAX};int8_t g=gains[gain_i];for(unsigned mode=0;mode<3;mode++){size_t count=mode==0?0:mode==1?n-1:n;ptr[-1]=0x6d;for(size_t j=0;j<n;j++){uint64_t v=edges[(j+gain_i)%10]&mask;memcpy(ptr+j*sz,&v,sz);want[j]=j<count?eval(bits,v,g):v;}f(ptr,count,g);if(ptr[-1]!=0x6d){drop(base,pg);return 2;}for(size_t j=0;j<n;j++){uint64_t got=0;memcpy(&got,ptr+j*sz,sz);if(got!=want[j]){drop(base,pg);return 3;}}}}drop(base,pg);return 0;}
extern void run_i8_1(void*,size_t,int8_t);
extern void run_i8_3(void*,size_t,int8_t);
extern void run_i8_4(void*,size_t,int8_t);
extern void run_i8_5(void*,size_t,int8_t);
extern void run_i8_15(void*,size_t,int8_t);
extern void run_i8_16(void*,size_t,int8_t);
extern void run_i8_17(void*,size_t,int8_t);
extern void run_i8_31(void*,size_t,int8_t);
extern void run_i8_32(void*,size_t,int8_t);
extern void run_i8_33(void*,size_t,int8_t);
extern void run_i8_63(void*,size_t,int8_t);
extern void run_i8_64(void*,size_t,int8_t);
extern void run_i8_65(void*,size_t,int8_t);
extern void run_i16_1(void*,size_t,int8_t);
extern void run_i16_3(void*,size_t,int8_t);
extern void run_i16_4(void*,size_t,int8_t);
extern void run_i16_5(void*,size_t,int8_t);
extern void run_i16_15(void*,size_t,int8_t);
extern void run_i16_16(void*,size_t,int8_t);
extern void run_i16_17(void*,size_t,int8_t);
extern void run_i16_31(void*,size_t,int8_t);
extern void run_i16_32(void*,size_t,int8_t);
extern void run_i16_33(void*,size_t,int8_t);
extern void run_i16_63(void*,size_t,int8_t);
extern void run_i16_64(void*,size_t,int8_t);
extern void run_i16_65(void*,size_t,int8_t);
extern void run_i32_1(void*,size_t,int8_t);
extern void run_i32_3(void*,size_t,int8_t);
extern void run_i32_4(void*,size_t,int8_t);
extern void run_i32_5(void*,size_t,int8_t);
extern void run_i32_15(void*,size_t,int8_t);
extern void run_i32_16(void*,size_t,int8_t);
extern void run_i32_17(void*,size_t,int8_t);
extern void run_i32_31(void*,size_t,int8_t);
extern void run_i32_32(void*,size_t,int8_t);
extern void run_i32_33(void*,size_t,int8_t);
extern void run_i32_63(void*,size_t,int8_t);
extern void run_i32_64(void*,size_t,int8_t);
extern void run_i32_65(void*,size_t,int8_t);
extern void run_i64_1(void*,size_t,int8_t);
extern void run_i64_3(void*,size_t,int8_t);
extern void run_i64_4(void*,size_t,int8_t);
extern void run_i64_5(void*,size_t,int8_t);
extern void run_i64_15(void*,size_t,int8_t);
extern void run_i64_16(void*,size_t,int8_t);
extern void run_i64_17(void*,size_t,int8_t);
extern void run_i64_31(void*,size_t,int8_t);
extern void run_i64_32(void*,size_t,int8_t);
extern void run_i64_33(void*,size_t,int8_t);
extern void run_i64_63(void*,size_t,int8_t);
extern void run_i64_64(void*,size_t,int8_t);
extern void run_i64_65(void*,size_t,int8_t);
int32_t exercise(void){
if(exercise_one(run_i8_1,8,1))return 1;
if(exercise_one(run_i8_3,8,3))return 2;
if(exercise_one(run_i8_4,8,4))return 3;
if(exercise_one(run_i8_5,8,5))return 4;
if(exercise_one(run_i8_15,8,15))return 5;
if(exercise_one(run_i8_16,8,16))return 6;
if(exercise_one(run_i8_17,8,17))return 7;
if(exercise_one(run_i8_31,8,31))return 8;
if(exercise_one(run_i8_32,8,32))return 9;
if(exercise_one(run_i8_33,8,33))return 10;
if(exercise_one(run_i8_63,8,63))return 11;
if(exercise_one(run_i8_64,8,64))return 12;
if(exercise_one(run_i8_65,8,65))return 13;
if(exercise_one(run_i16_1,16,1))return 14;
if(exercise_one(run_i16_3,16,3))return 15;
if(exercise_one(run_i16_4,16,4))return 16;
if(exercise_one(run_i16_5,16,5))return 17;
if(exercise_one(run_i16_15,16,15))return 18;
if(exercise_one(run_i16_16,16,16))return 19;
if(exercise_one(run_i16_17,16,17))return 20;
if(exercise_one(run_i16_31,16,31))return 21;
if(exercise_one(run_i16_32,16,32))return 22;
if(exercise_one(run_i16_33,16,33))return 23;
if(exercise_one(run_i16_63,16,63))return 24;
if(exercise_one(run_i16_64,16,64))return 25;
if(exercise_one(run_i16_65,16,65))return 26;
if(exercise_one(run_i32_1,32,1))return 27;
if(exercise_one(run_i32_3,32,3))return 28;
if(exercise_one(run_i32_4,32,4))return 29;
if(exercise_one(run_i32_5,32,5))return 30;
if(exercise_one(run_i32_15,32,15))return 31;
if(exercise_one(run_i32_16,32,16))return 32;
if(exercise_one(run_i32_17,32,17))return 33;
if(exercise_one(run_i32_31,32,31))return 34;
if(exercise_one(run_i32_32,32,32))return 35;
if(exercise_one(run_i32_33,32,33))return 36;
if(exercise_one(run_i32_63,32,63))return 37;
if(exercise_one(run_i32_64,32,64))return 38;
if(exercise_one(run_i32_65,32,65))return 39;
if(exercise_one(run_i64_1,64,1))return 40;
if(exercise_one(run_i64_3,64,3))return 41;
if(exercise_one(run_i64_4,64,4))return 42;
if(exercise_one(run_i64_5,64,5))return 43;
if(exercise_one(run_i64_15,64,15))return 44;
if(exercise_one(run_i64_16,64,16))return 45;
if(exercise_one(run_i64_17,64,17))return 46;
if(exercise_one(run_i64_31,64,31))return 47;
if(exercise_one(run_i64_32,64,32))return 48;
if(exercise_one(run_i64_33,64,33))return 49;
if(exercise_one(run_i64_63,64,63))return 50;
if(exercise_one(run_i64_64,64,64))return 51;
if(exercise_one(run_i64_65,64,65))return 52;
return 0;}