#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
typedef unsigned __int128 Big;
typedef struct {uint64_t lo,hi;} Wide;
typedef struct {Wide bits;} Signed;
_Static_assert(sizeof(Wide)==16 && _Alignof(Wide)==8 && offsetof(Wide,hi)==8,"layout");
_Static_assert(sizeof(Signed)==16 && _Alignof(Signed)==8 && offsetof(Signed,bits)==0,"layout");
static uint64_t rand64(uint64_t *state){*state^=*state<<13;*state^=*state>>7;*state^=*state<<17;return *state;}
static Wide pack(Big x){return (Wide){(uint64_t)x,(uint64_t)(x>>64)};}
static Big unpack(Wide x){return ((Big)x.hi<<64)|x.lo;}
static Big delta(uint32_t index){return ((Big)(UINT64_C(9223372036854775809)+index)<<64)|(UINT64_MAX-index);}
static Big subtractor(void){return ((Big)1<<64)|UINT64_C(12297829382473034410);}
static Big expected(Big x,uint32_t index){return ((x+delta(index))^(((Big)UINT64_C(12297829382473034410)<<64)|UINT64_C(2459565876494606882)))-subtractor();}
static void fill(Wide *a,uint32_t n){uint64_t s=UINT64_C(0x123456789abcdef);const uint64_t edge[]={0,1,2,UINT64_MAX-1,UINT64_MAX,UINT64_C(0x8000000000000000),UINT64_C(0x7fffffffffffffff),UINT64_C(0xaaaaaaaaaaaaaaaa),UINT64_C(0x2222222222222222)};
 for(uint32_t i=0;i<n;i++){a[i]=(Wide){rand64(&s),rand64(&s)};if(i<81)a[i]=(Wide){edge[i%9],edge[i/9]};}}
