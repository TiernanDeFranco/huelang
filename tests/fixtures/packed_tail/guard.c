#ifndef _WIN32
#define _GNU_SOURCE
#endif
#include <stdint.h>
#include <stddef.h>
#include <string.h>
#ifdef _WIN32
#include <windows.h>
#else
#include <unistd.h>
#include <sys/mman.h>
#endif
typedef struct {float x,y,z;} Vec3;
typedef struct {float x;int32_t y;} Vec2;
typedef struct {Vec3 target,source;} Tail12;
typedef struct {Vec2 target,source;} Tail8;
extern int32_t tail12(Tail12*);
extern int32_t tail8(Tail8*);
_Static_assert(sizeof(Tail12)==24&&sizeof(Tail8)==16,"exact tail layouts");
int32_t run_guard(void){
 size_t page; unsigned char* base;
#ifdef _WIN32
 SYSTEM_INFO info;GetSystemInfo(&info);page=info.dwPageSize;
 base=VirtualAlloc(0,page*2,MEM_RESERVE|MEM_COMMIT,PAGE_READWRITE);if(!base)return 20;
 DWORD prior;if(!VirtualProtect(base+page,page,PAGE_NOACCESS,&prior)){VirtualFree(base,0,MEM_RELEASE);return 21;}
#else
 page=(size_t)sysconf(_SC_PAGESIZE);base=mmap(0,page*2,PROT_READ|PROT_WRITE,MAP_PRIVATE|MAP_ANONYMOUS,-1,0);if(base==MAP_FAILED)return 20;
 if(mprotect(base+page,page,PROT_NONE)){munmap(base,page*2);return 21;}
#endif
 int32_t result=0;unsigned char saved[12];
 memset(base,0xA5,page);
 Tail12 *p=(Tail12*)(base+page-sizeof(Tail12));p->source=(Vec3){1.25f,-2.5f,3.75f};memcpy(saved,&p->source,12);
 int32_t a=tail12(p);if(a||memcmp(&p->target,saved,12)||p->source.x!=77.f||p->source.y!=-2.5f||p->source.z!=3.75f||base[page-sizeof(Tail12)-1]!=0xA5)result=22;
 memset(base,0xA5,page);
 Tail8 *q=(Tail8*)(base+page-sizeof(Tail8));q->source=(Vec2){-1.25f,-123456};memcpy(saved,&q->source,8);
 int32_t b=tail8(q);if(b||memcmp(&q->target,saved,8)||q->source.y!=77||q->source.x!=-1.25f||base[page-sizeof(Tail8)-1]!=0xA5)result=23;
#ifdef _WIN32
 VirtualFree(base,0,MEM_RELEASE);
#else
 munmap(base,page*2);
#endif
 return result;
}
