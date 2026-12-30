#include <stdint.h>
#include <stddef.h>
#include <string.h>
#include <stdio.h>
#include <windows.h>
#define N 1024
struct Dwords{uint32_t x,y;};
struct Qwords{uint64_t x,y;};
struct Frame{struct Dwords d[N];struct Qwords q[N];};
extern void hue_d_narrow(struct Frame*,size_t,uint32_t);
extern void hue_d_wide(struct Frame*,size_t,uint32_t);
extern void hue_d_nonflat(struct Frame*,size_t,uint32_t);
extern void hue_q_narrow(struct Frame*,size_t,uint64_t);
extern void hue_q_split(struct Frame*,size_t);
extern void hue_q_wide(struct Frame*,size_t,uint64_t);
static struct Frame initial,actual,expected;
_Static_assert(sizeof(struct Dwords)==8 && offsetof(struct Dwords,y)==4,"dword layout");
_Static_assert(sizeof(struct Qwords)==16 && offsetof(struct Qwords,y)==8,"qword layout");
static void c_d(struct Frame*f,size_t n,uint32_t k){unsigned char *bytes=(unsigned char*)f->d;for(size_t i=0;i<n*sizeof(struct Dwords);i+=sizeof(uint32_t)){uint32_t v;memcpy(&v,bytes+i,sizeof v);v=(v&32767u)*(k&32767u);memcpy(bytes+i,&v,sizeof v);}}
static void c_q(struct Frame*f,size_t n,uint64_t k){unsigned char *bytes=(unsigned char*)f->q;for(size_t i=0;i<n*sizeof(struct Qwords);i+=sizeof(uint64_t)){uint64_t v;memcpy(&v,bytes+i,sizeof v);v=(v&UINT32_MAX)*(k&UINT32_MAX);memcpy(bytes+i,&v,sizeof v);}}
static double ns(void){LARGE_INTEGER t,f;QueryPerformanceCounter(&t);QueryPerformanceFrequency(&f);return (double)t.QuadPart*1e9/(double)f.QuadPart;}
typedef void(*Dfn)(struct Frame*,size_t,uint32_t);
typedef void(*Qfn)(struct Frame*,size_t,uint64_t);
static double time_d(Dfn volatile f,struct Frame*p,size_t n,uint32_t k){double t=ns();for(unsigned i=0;i<2000;i++)f(p,n,k);return(ns()-t)/2000;}
static double time_q(Qfn volatile f,struct Frame*p,size_t n,uint64_t k){double t=ns();for(unsigned i=0;i<2000;i++)f(p,n,k);return(ns()-t)/2000;}
int32_t oracle(void){
 uint64_t r=UINT64_C(0x09ca11f38bbafe9b);
 const uint64_t edges[]={0,1,32766,32767,32768,65535,65536,UINT32_MAX-1,UINT32_MAX,UINT64_C(4294967296),UINT64_C(1099511627775),UINT64_MAX};
 for(size_t i=0;i<N;i++){r=r*UINT64_C(6364136223846793005)+1;uint64_t v=i<sizeof edges/sizeof edges[0]?edges[i]:r;initial.d[i]=(struct Dwords){(uint32_t)v,(uint32_t)(r>>32)};initial.q[i]=(struct Qwords){v,~r};}
 const size_t sizes[]={0,1,2,3,4,5,7,8,15,16,17,31,63,64,255,256,257,1023,1024};
 for(unsigned s=0;s<6;s++)for(size_t g=0;g<sizeof edges/sizeof edges[0];g++)for(size_t z=0;z<sizeof sizes/sizeof sizes[0];z++){
  size_t n=sizes[z];uint64_t k=edges[g];actual=initial;expected=initial;
  switch(s){case 0:hue_d_narrow(&actual,n,(uint32_t)k);break;case 1:hue_d_wide(&actual,n,(uint32_t)k);break;case 2:hue_d_nonflat(&actual,n,(uint32_t)k);break;case 3:hue_q_narrow(&actual,n,k);break;case 4:hue_q_split(&actual,n);break;case 5:hue_q_wide(&actual,n,k);break;}
  for(size_t i=0;i<n;i++){
   struct Dwords d=initial.d[i];struct Qwords q=initial.q[i];uint32_t a=(uint32_t)k;
   switch(s){case 0:expected.d[i]=(struct Dwords){(d.x&32767u)*(a&32767u),(d.y&32767u)*(a&32767u)};break;case 1:expected.d[i]=(struct Dwords){(d.x&65535u)*(a&65535u),(d.y&65535u)*(a&65535u)};break;case 2:expected.d[i]=(struct Dwords){(d.y&32767u)*(a&32767u),(d.x&32767u)*(a&32767u)};break;case 3:expected.q[i]=(struct Qwords){(q.x&UINT32_MAX)*(k&UINT32_MAX),(q.y&UINT32_MAX)*(k&UINT32_MAX)};break;case 4:expected.q[i]=(struct Qwords){(q.x&UINT32_MAX)*(q.x>>32),(q.y&UINT32_MAX)*(q.y>>32)};break;case 5:expected.q[i]=(struct Qwords){(q.x&UINT64_C(1099511627775))*(k&65535),(q.y&UINT64_C(1099511627775))*(k&65535)};break;}
  }
  if(memcmp(&actual,&expected,sizeof actual))return 1+(int)s;
 }
 puts("size,variant,candidate_ns,c_ns");
 for(size_t n=256;n<=1024;n*=2)for(unsigned g=0;g<5;g++){
  uint32_t k=32767u-2*g;uint64_t wk=UINT32_MAX-2*g;double a,b;
  actual=initial;expected=initial;if(g&1){b=time_d(c_d,&expected,n,k);a=time_d(hue_d_narrow,&actual,n,k);}else{a=time_d(hue_d_narrow,&actual,n,k);b=time_d(c_d,&expected,n,k);}if(memcmp(&actual,&expected,sizeof actual))return 10;printf("%zu,dword%u,%.3f,%.3f\n",n,g,a,b);
  actual=initial;expected=initial;if(g&1){b=time_q(c_q,&expected,n,wk);a=time_q(hue_q_narrow,&actual,n,wk);}else{a=time_q(hue_q_narrow,&actual,n,wk);b=time_q(c_q,&expected,n,wk);}if(memcmp(&actual,&expected,sizeof actual))return 11;printf("%zu,qword%u,%.3f,%.3f\n",n,g,a,b);
 }
 return 0;
}
