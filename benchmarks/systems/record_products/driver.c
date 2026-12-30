#include <stdint.h>
#include <stddef.h>
#include <string.h>
#include <stdio.h>
#include <windows.h>
#define N 2048
struct Color{uint8_t r,g,b,a;};
struct WordPair{uint64_t lo,hi;};
struct Frame{struct Color colors[N];struct WordPair words[N];};
extern void hue_color(struct Frame*,size_t,uint8_t);
extern void hue_color_limit(struct Frame*,size_t);
extern void hue_color_nonuniform(struct Frame*,size_t);
extern void hue_color_nonflat(struct Frame*,size_t,uint8_t);
extern void hue_words(struct Frame*,size_t,uint64_t);
extern void hue_words_nonflat(struct Frame*,size_t,uint64_t);
static uint8_t col(uint8_t v,uint8_t g){return (v&15)*(g&15);}
static uint8_t col2(uint8_t v){return (v&15)*(v&7);}
static uint64_t word(uint64_t v,uint64_t g){return (v&UINT32_MAX)*(g&UINT32_MAX);}
static struct Frame initial,actual,expected;
// Same representation and semantics as the record kernels. Byte indexing
// through an unsigned-character pointer is explicitly valid C object access;
// memcpy avoids assuming an array of u64 spans the members of each struct.
_Static_assert(sizeof(struct Color)==4,"tightly packed color");
_Static_assert(sizeof(struct WordPair)==16 && offsetof(struct WordPair,hi)==8,"tightly packed words");
static void c_colors(struct Frame*f,size_t n,uint8_t k){unsigned char *bytes=(unsigned char*)f->colors;for(size_t i=0;i<n*sizeof(struct Color);i++)bytes[i]=(uint8_t)((bytes[i]&15u)*(k&15u));}
static void c_words(struct Frame*f,size_t n,uint64_t k){unsigned char *bytes=(unsigned char*)f->words;for(size_t i=0;i<n*sizeof(struct WordPair);i+=sizeof(uint64_t)){uint64_t v;memcpy(&v,bytes+i,sizeof v);v=(v&UINT32_MAX)*(k&UINT32_MAX);memcpy(bytes+i,&v,sizeof v);}}
static double ns(void){LARGE_INTEGER t,f;QueryPerformanceCounter(&t);QueryPerformanceFrequency(&f);return (double)t.QuadPart*1e9/(double)f.QuadPart;}
typedef void(*ColorFn)(struct Frame*,size_t,uint8_t);
typedef void(*WordFn)(struct Frame*,size_t,uint64_t);
static double time_color(ColorFn volatile f,struct Frame*p,size_t n,uint8_t k){double t=ns();for(unsigned i=0;i<2000;i++)f(p,n,k);return(ns()-t)/2000;}
static double time_word(WordFn volatile f,struct Frame*p,size_t n,uint64_t k){double t=ns();for(unsigned i=0;i<2000;i++)f(p,n,k);return(ns()-t)/2000;}
int32_t oracle(void){
 uint64_t r=UINT64_C(0xf23452fffeeab129);
 const uint64_t edges[]={0,1,15,16,17,255,256,32767,65535,UINT32_MAX-1,UINT32_MAX,UINT64_C(4294967296),UINT64_MAX};
 for(size_t i=0;i<N;i++){r=r*UINT64_C(6364136223846793005)+1;initial.colors[i]=(struct Color){(uint8_t)i,(uint8_t)(r>>8),(uint8_t)(r>>16),(uint8_t)(r>>32)};initial.words[i]=(struct WordPair){i<sizeof edges/sizeof edges[0]?edges[i]:r,~r};}
 const size_t sizes[]={0,1,2,3,4,5,7,8,15,16,17,31,63,64,255,256,257,2047,2048};
 for(unsigned s=0;s<6;s++)for(size_t g=0;g<sizeof edges/sizeof edges[0];g++)for(size_t z=0;z<sizeof sizes/sizeof sizes[0];z++){
  size_t n=sizes[z];uint64_t k=edges[g];actual=initial;expected=initial;
  switch(s){case 0:hue_color(&actual,n,(uint8_t)k);break;case 1:hue_color_limit(&actual,n);break;case 2:hue_color_nonuniform(&actual,n);break;case 3:hue_color_nonflat(&actual,n,(uint8_t)k);break;case 4:hue_words(&actual,n,k);break;case 5:hue_words_nonflat(&actual,n,k);break;}
  for(size_t i=0;i<n;i++){
   struct Color c=initial.colors[i];struct WordPair w=initial.words[i];uint8_t b=(uint8_t)k;
   switch(s){case 0:expected.colors[i]=(struct Color){col(c.r,b),col(c.g,b),col(c.b,b),col(c.a,b)};break;case 1:expected.colors[i]=(struct Color){(c.r&15)*17,(c.g&15)*17,(c.b&15)*17,(c.a&15)*17};break;case 2:expected.colors[i]=(struct Color){col2(c.r),col2(c.g),col2(c.b),col2(c.a)};break;case 3:expected.colors[i]=(struct Color){col(c.g,b),col(c.r,b),col(c.b,b),col(c.a,b)};break;case 4:expected.words[i]=(struct WordPair){word(w.lo,k),word(w.hi,k)};break;case 5:expected.words[i]=(struct WordPair){word(w.hi,k),word(w.lo,k)};break;}
  }
  if(memcmp(&actual,&expected,sizeof actual))return 1+(int)s;
 }
 puts("size,variant,candidate_ns,c_ns");
 for(size_t n=256;n<=2048;n*=n==256?4:2)for(unsigned g=0;g<5;g++){
  uint8_t k=3+g*2;uint64_t wk=UINT32_MAX-2*g;double a,b;
  actual=initial;expected=initial;if(g&1){b=time_color(c_colors,&expected,n,k);a=time_color(hue_color,&actual,n,k);}else{a=time_color(hue_color,&actual,n,k);b=time_color(c_colors,&expected,n,k);}if(memcmp(&actual,&expected,sizeof actual))return 10;printf("%zu,color%u,%.3f,%.3f\n",n,g,a,b);
  actual=initial;expected=initial;if(g&1){b=time_word(c_words,&expected,n,wk);a=time_word(hue_words,&actual,n,wk);}else{a=time_word(hue_words,&actual,n,wk);b=time_word(c_words,&expected,n,wk);}if(memcmp(&actual,&expected,sizeof actual))return 11;printf("%zu,word%u,%.3f,%.3f\n",n,g,a,b);
 }
 return 0;
}
