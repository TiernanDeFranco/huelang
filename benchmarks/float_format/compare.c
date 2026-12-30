#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <windows.h>
typedef uint64_t (*fmt64)(double,uint8_t*,uint64_t);
typedef uint64_t (*fmt32)(float,uint8_t*,uint64_t);
uint64_t hue_fmt_float64(double,uint8_t*,uint64_t);
uint64_t hue_fmt_float32(float,uint8_t*,uint64_t);
uint64_t base_fmt_float64(double,uint8_t*,uint64_t);
uint64_t base_fmt_float32(float,uint8_t*,uint64_t);
static volatile uint64_t sink;
static uint64_t vals[2048];
static double clock_sec(void){LARGE_INTEGER x,f;QueryPerformanceCounter(&x);QueryPerformanceFrequency(&f);return (double)x.QuadPart/f.QuadPart;}
static double bench64(fmt64 f,int rounds){
 uint8_t b[40];uint64_t s=0;double st=clock_sec();
 for(int r=0;r<rounds;r++)for(int i=0;i<2048;i++){double x;memcpy(&x,&vals[i],8);uint64_t n=f(x,b,40);s+=n+b[0];}
 sink=s;return (clock_sec()-st)*1e9/(rounds*2048);
}
static double bench32(fmt32 f,int rounds){
 uint8_t b[40];uint64_t s=0;double st=clock_sec();
 for(int r=0;r<rounds;r++)for(int i=0;i<2048;i++){uint32_t bits=(uint32_t)(vals[i]>>16);float x;memcpy(&x,&bits,4);uint64_t n=f(x,b,40);s+=n+b[0];}
 sink=s;return (clock_sec()-st)*1e9/(rounds*2048);
}
int main(void){
 uint64_t rng=UINT64_C(0x7346a09ff0be1234);
 for(int i=0;i<2048;i++){rng=rng*UINT64_C(6364136223846793005)+1;vals[i]=rng;double x;memcpy(&x,&rng,8);uint8_t a[40],b[40];uint64_t n=base_fmt_float64(x,a,40),m=hue_fmt_float64(x,b,40);if(n!=m||memcmp(a,b,n)){printf("64 mismatch %d\n",i);return 1;}float y;uint32_t k=(uint32_t)(rng>>16);memcpy(&y,&k,4);n=base_fmt_float32(y,a,40);m=hue_fmt_float32(y,b,40);if(n!=m||memcmp(a,b,n)){printf("32 mismatch %d\n",i);return 2;}}
 puts("4096 exact baseline comparisons passed");
 bench64(hue_fmt_float64,2);bench64(base_fmt_float64,1);bench32(hue_fmt_float32,2);bench32(base_fmt_float32,1);
 for(int i=0;i<7;i++){
   double a,b,c,d;
   if(i%2){b=bench64(hue_fmt_float64,4);a=bench64(base_fmt_float64,4);d=bench32(hue_fmt_float32,12);c=bench32(base_fmt_float32,12);}
   else{a=bench64(base_fmt_float64,4);b=bench64(hue_fmt_float64,4);c=bench32(base_fmt_float32,12);d=bench32(hue_fmt_float32,12);}
   printf("%d,%.3f,%.3f,%.3f,%.3f\n",i,a,b,c,d);fflush(stdout);
 }
 return 0;
}
