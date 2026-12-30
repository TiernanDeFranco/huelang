#ifndef _WIN32
#define _GNU_SOURCE
#endif
#include <stdint.h>
#include <stddef.h>
#include <string.h>
#include <math.h>
#ifdef _WIN32
#include <windows.h>
#else
#include <sys/mman.h>
#include <unistd.h>
#endif
typedef struct {float v[@WIDTH@];} V;
typedef struct {V position[67],previous[67];} Frame;
extern void run(Frame*,size_t);
_Static_assert(sizeof(V)==@WIDTH@*4,"plain float record");
static const int active[@WIDTH@]={@ACTIVE@};
static uint32_t bits(const float *f){uint32_t v;memcpy(&v,f,4);return v;}
static void frombits(float *p,uint32_t v){memcpy(p,&v,4);}
int32_t exercise(void){
 size_t page;unsigned char *base;
#ifdef _WIN32
 SYSTEM_INFO si;GetSystemInfo(&si);page=si.dwPageSize;
 base=VirtualAlloc(0,page*2,MEM_RESERVE|MEM_COMMIT,PAGE_READWRITE);if(!base)return 101;
 DWORD prior;if(!VirtualProtect(base+page,page,PAGE_NOACCESS,&prior)){VirtualFree(base,0,MEM_RELEASE);return 102;}
#else
 page=(size_t)sysconf(_SC_PAGESIZE);base=mmap(0,page*2,PROT_READ|PROT_WRITE,MAP_PRIVATE|MAP_ANONYMOUS,-1,0);if(base==MAP_FAILED)return 101;
 if(mprotect(base+page,page,PROT_NONE)){munmap(base,page*2);return 102;}
#endif
 if(sizeof(Frame)>=page)return 103;
 Frame *f=(Frame*)(base+page-sizeof(Frame));Frame old;
 const uint32_t special[]={0,0x80000000u,0x7f800000u,0xff800000u,0x7fc12345u,0x7f812345u,1u,0x807fffffu,0x3fa00000u};
 int result=0;
 for(size_t n=0;n<=67&&!result;n++)for(unsigned seed=0;seed<5&&!result;seed++){
  memset(base,0xA5,page);
  unsigned key=0x12345678u+seed;
  for(size_t i=0;i<67;i++)for(unsigned k=0;k<@WIDTH@;k++){
   key=key*1664525u+1013904223u;
   uint32_t raw=special[(i+k+seed)%9];
   if(active[k] && (raw&0x7f800000u)==0x7f800000u && (raw&0x007fffffu))raw=key&0x7f7fffffu;
   frombits(&f->position[i].v[k],raw);
   frombits(&f->previous[i].v[k],key);
  }
  memcpy(&old,f,sizeof(old));run(f,n);
  if(base[page-sizeof(Frame)-1]!=0xA5){result=1;break;}
  for(size_t i=0;i<67;i++)for(unsigned k=0;k<@WIDTH@;k++){
   uint32_t expected=bits(&old.position[i].v[k]);
   if(i<n && active[k]){volatile float changed=old.position[i].v[k]@OP@0.125f;expected=bits((const float*)&changed);}
   if(bits(&f->position[i].v[k])!=expected){result=2;break;}
   if(bits(&f->previous[i].v[k])!=bits(i<n?&old.position[i].v[k]:&old.previous[i].v[k])){result=3;break;}
  }
 }
#ifdef _WIN32
 VirtualFree(base,0,MEM_RELEASE);
#else
 munmap(base,page*2);
#endif
 return result;
}
