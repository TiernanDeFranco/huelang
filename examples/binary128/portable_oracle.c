#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <stdlib.h>
struct F128{uint64_t lo,hi;};
extern struct F128 hue_quad_add(struct F128,struct F128),hue_quad_sub(struct F128,struct F128),hue_quad_mul(struct F128,struct F128),hue_quad_div(struct F128,struct F128),hue_quad_from_f64(double);
extern double hue_quad_to_f64(struct F128);
extern uint8_t hue_quad_eq(struct F128,struct F128),hue_quad_lt(struct F128,struct F128);
static uint64_t rng=0x123456789abcdef0ULL;
static uint64_t rnd(void){rng^=rng<<13;rng^=rng>>7;rng^=rng<<17;return rng;}
static __float128 get(struct F128 v){__float128 x;memcpy(&x,&v,16);return x;}
static struct F128 put(__float128 x){struct F128 v;memcpy(&v,&x,16);return v;}
static int isnan128(struct F128 a){return ((a.hi>>48)&32767)==32767 && (a.lo||(a.hi&0xffffffffffffULL));}
static int same(struct F128 a,struct F128 b){return (a.lo==b.lo&&a.hi==b.hi)||(isnan128(a)&&isnan128(b));}
int main(void){
 for(int i=0;i<100000;i++){
  struct F128 a={rnd(),rnd()}, b={rnd(),rnd()};
  switch(i%5){case 0:b.hi=(b.hi&0x8000ffffffffffffULL)|(a.hi&0x7fff000000000000ULL);break;case 1:a.hi&=0x8000ffffffffffffULL;break;case 2:b.hi&=0x8000ffffffffffffULL;break;}
  __float128 x=get(a),y=get(b);
  if(!same(hue_quad_add(a,b),put(x+y))||!same(hue_quad_sub(a,b),put(x-y))||!same(hue_quad_mul(a,b),put(x*y))||!same(hue_quad_div(a,b),put(x/y))||hue_quad_eq(a,b)!=(x==y)||hue_quad_lt(a,b)!=(x<y)){printf("mismatch %d\n",i);return 1;}
  uint64_t raw=rnd();double z;memcpy(&z,&raw,8);
  if(!same(hue_quad_from_f64(z),put((__float128)z)))return 2;
  double got=hue_quad_to_f64(a),expected=(double)x;uint64_t g,e;memcpy(&g,&got,8);memcpy(&e,&expected,8);
  if(g!=e && !(got!=got&&expected!=expected))return 3;
 }
 puts("100000 cases, eight operations per case passed");return 0;
}
