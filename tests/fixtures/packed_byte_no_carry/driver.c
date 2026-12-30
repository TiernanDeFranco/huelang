#include <stdint.h>
#include <stddef.h>
#include <string.h>
#define N 1024
struct Frame { uint8_t values[N]; };
extern void call_exact_limit(struct Frame*,size_t);
extern void call_exact_variable(struct Frame*,size_t,uint8_t);
extern void call_exact_reversed(struct Frame*,size_t,uint8_t);
extern void call_nonuniform_refusal(struct Frame*,size_t);
extern void call_contract_refusal(struct Frame*,size_t,uint8_t);
int32_t oracle(void){
 static struct Frame initial,actual,expected;
 uint32_t r=UINT32_C(0x3b1101ff);
 for(size_t i=0;i<N;i++){r=r*1664525u+1013904223u;initial.values[i]=i<256?(uint8_t)i:(uint8_t)(r>>16);}
 const size_t sizes[]={0,1,2,3,4,5,7,8,15,16,17,31,63,64,255,256,257,1023,1024};
 const uint8_t gains[]={0,1,2,7,15,16,17,127,128,254,255};
 for(size_t s=0;s<5;s++)for(size_t g=0;g<sizeof gains/sizeof gains[0];g++)for(size_t z=0;z<sizeof sizes/sizeof sizes[0];z++){
  size_t n=sizes[z];uint8_t gain=gains[g];actual=initial;expected=initial;
  switch(s){case 0:call_exact_limit(&actual,n);break;case 1:call_exact_variable(&actual,n,gain);break;case 2:call_exact_reversed(&actual,n,gain);break;case 3:call_nonuniform_refusal(&actual,n);break;case 4:call_contract_refusal(&actual,n,gain%2);break;}
  for(size_t i=0;i<n;i++){unsigned v=initial.values[i],factor=gain;switch(s){case 0:v%=16;factor=17;break;case 1:v%=16;factor=factor%16+1;break;case 2:v%=16;factor%=16;break;case 3:factor=v/16;v%=16;break;case 4:factor%=2;break;}if(v*factor>255)return 20;expected.values[i]=(uint8_t)(v*factor);}
  if(memcmp(&actual,&expected,sizeof actual))return 1+(int)s;
 }
 return 0;
}
