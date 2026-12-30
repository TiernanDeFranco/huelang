#include <stdint.h>
#include <stddef.h>
#include <string.h>
#define N 1024
struct Frame { uint64_t values[N]; };
extern void call_affine_narrow(struct Frame*,size_t,uint32_t);
extern void call_dead_narrow(struct Frame*,size_t,uint32_t);
extern void call_narrow_first(struct Frame*,size_t,uint32_t);
extern void call_narrow_both(struct Frame*,size_t);
extern void call_wide_dword_refusal(struct Frame*,size_t,uint16_t);
extern void call_carry_dword_refusal(struct Frame*,size_t,uint16_t);
int32_t oracle(void){
 static struct Frame initial,actual,expected;
 uint64_t r=UINT64_C(0x67659885489ffbca);
 const uint64_t edges[]={0,1,65535,65536,UINT32_MAX-1,UINT32_MAX,UINT64_C(4294967296),UINT64_C(4294967297),UINT64_C(1099511627775),UINT64_C(1099511627776),UINT64_MAX};
 for(size_t i=0;i<N;i++){r=r*UINT64_C(6364136223846793005)+1;initial.values[i]=i<sizeof edges/sizeof edges[0]?edges[i]:r;}
 const size_t sizes[]={0,1,2,3,4,5,7,8,15,16,17,31,63,64,255,256,257,1023,1024};
 for(size_t s=0;s<6;s++)for(size_t g=0;g<sizeof edges/sizeof edges[0];g++)for(size_t z=0;z<sizeof sizes/sizeof sizes[0];z++){
  size_t n=sizes[z];actual=initial;expected=initial;
  switch(s){case 0:call_narrow_first(&actual,n,(uint32_t)edges[g]);break;case 1:call_narrow_both(&actual,n);break;case 2:call_wide_dword_refusal(&actual,n,(uint16_t)edges[g]);break;case 3:call_carry_dword_refusal(&actual,n,(uint16_t)edges[g]);break;case 4:call_affine_narrow(&actual,n,(uint32_t)edges[g]);break;case 5:call_dead_narrow(&actual,n,(uint32_t)edges[g]);break;}
  for(size_t i=0;i<n;i++){uint64_t v=initial.values[i],factor=edges[g];switch(s){case 0:v%=UINT64_C(4294967296);factor=(uint32_t)factor;break;case 1:factor=v/UINT64_C(4294967296);v%=UINT64_C(4294967296);break;case 2:v%=UINT64_C(1099511627776);factor=(uint16_t)factor;break;case 3:v=v%UINT64_C(4294967296)+1;factor=(uint16_t)factor;break;case 4:factor=(uint32_t)factor;v=((v|factor)^1024)&UINT32_MAX;break;case 5:v^=1;factor=1;break;}if(factor && v>UINT64_MAX/factor)return 20;expected.values[i]=v*factor;}
  if(memcmp(&actual,&expected,sizeof actual))return 1+(int)s;
 }
 return 0;
}
