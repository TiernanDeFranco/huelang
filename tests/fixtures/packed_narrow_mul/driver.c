#include <stdint.h>
#include <stddef.h>
#include <string.h>
#define N 1024
struct Frame { uint32_t values[N]; };
extern void call_narrow_byte(struct Frame*,size_t,uint8_t);
extern void call_narrow_two_masks(struct Frame*,size_t,uint16_t);
extern void call_wide_refusal(struct Frame*,size_t,uint16_t);
extern void call_carry_refusal(struct Frame*,size_t,uint16_t);
int32_t oracle(void){
  static struct Frame initial, actual, expected;
  uint32_t r=0x8AFAAE25;
  const uint32_t edges[]={0,1,32766,32767,32768,32769,65534,65535,65536,UINT32_MAX};
  for(size_t i=0;i<N;i++){r=r*1664525u+1013904223u; initial.values[i]=i<sizeof edges/sizeof edges[0]?edges[i]:r;}
  const size_t sizes[]={0,1,2,3,4,5,7,8,15,16,17,31,63,64,255,256,257,1023,1024};
  const uint16_t gains[]={0,1,127,128,255,32766,32767,32768,32769,65534,65535};
  for(unsigned scenario=0;scenario<4;scenario++)for(size_t g=0;g<sizeof gains/sizeof gains[0];g++)for(size_t z=0;z<sizeof sizes/sizeof sizes[0];z++){
    const size_t n=sizes[z]; const uint16_t gain=gains[g]; actual=initial; expected=initial;
    switch(scenario){case 0:call_narrow_byte(&actual,n,(uint8_t)gain);break;case 1:call_narrow_two_masks(&actual,n,gain);break;case 2:call_wide_refusal(&actual,n,gain);break;case 3:call_carry_refusal(&actual,n,gain);break;}
    for(size_t i=0;i<n;i++){
      uint64_t v=initial.values[i], coef=gain;
      if(scenario==0){v%=32768;coef=(uint8_t)gain;}
      if(scenario==1){v%=32768;coef%=32768;}
      if(scenario==2)v%=65536;
      if(scenario==3){v=v%32768+1;coef%=32768;}
      const uint64_t result=v*coef; if(result>UINT32_MAX)return 20;expected.values[i]=(uint32_t)result;
    }
    if(memcmp(&actual,&expected,sizeof actual))return 1+scenario;
  }
  return 0;
}
