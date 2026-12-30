#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <windows.h>
static uint64_t nanos(void){LARGE_INTEGER v,f;QueryPerformanceCounter(&v);QueryPerformanceFrequency(&f);return (uint64_t)((long double)v.QuadPart * 1e9L/f.QuadPart);}
__declspec(noinline) static size_t count(const uint64_t *v,size_t n,uint64_t t){size_t c=0;for(size_t i=0;i<n;++i)c+=v[i]>=t;return c;}
int main(void){uint64_t a=nanos();uint64_t *v=malloc(65536*sizeof *v);if(!v)return 1;for(uint64_t i=0;i<65536;i++)v[i]=i;uint64_t b=nanos();size_t total=0;for(uint64_t r=0;r<1024;r++)total+=count(v,65536,32000+r);uint64_t c=nanos();printf("%llu\n%llu\n%llu\n",(unsigned long long)(b-a),(unsigned long long)(c-b),(unsigned long long)total);free(v);}
