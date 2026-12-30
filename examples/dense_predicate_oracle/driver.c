#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
struct U{uint64_t values[65];};struct S{int64_t values[65];};
extern size_t hue_u64_ge(const struct U*,size_t,uint64_t);
extern size_t hue_u64_gt(const struct U*,size_t,uint64_t);
extern size_t hue_u64_le(const struct U*,size_t,uint64_t);
extern size_t hue_u64_lt(const struct U*,size_t,uint64_t);
extern size_t hue_u64_eq(const struct U*,size_t,uint64_t);
extern size_t hue_u64_ne(const struct U*,size_t,uint64_t);
extern size_t hue_i64_ge(const struct S*,size_t,int64_t);
extern size_t hue_i64_gt(const struct S*,size_t,int64_t);
extern size_t hue_i64_le(const struct S*,size_t,int64_t);
extern size_t hue_i64_lt(const struct S*,size_t,int64_t);
extern size_t hue_i64_eq(const struct S*,size_t,int64_t);
extern size_t hue_i64_ne(const struct S*,size_t,int64_t);
int run(void){struct U u; struct S s;size_t checks=0;uint64_t seed=27;
for(size_t i=0;i<65;i++){seed=seed*UINT64_C(6364136223846793005)+UINT64_C(1442695040888963407);u.values[i]=seed;memcpy(&s.values[i],&seed,8);}
u.values[0]=0;u.values[1]=UINT64_MAX;u.values[2]=UINT64_C(1)<<63;u.values[3]=u.values[2]-1;
s.values[0]=0;s.values[1]=-1;s.values[2]=INT64_MIN;s.values[3]=INT64_MAX;
for(size_t n=0;n<=65;n++){for(size_t k=0;k<8;k++){uint64_t th=u.values[k];int64_t sh=s.values[k];
{size_t expected=0;for(size_t i=0;i<n;i++)expected+=u.values[i]>=th;size_t actual=hue_u64_ge(&u,n,th);if(actual!=expected){printf("mismatch u64_ge n=%zu expected=%zu got=%zu\n",n,expected,actual);return 1;}checks++;}
{size_t expected=0;for(size_t i=0;i<n;i++)expected+=u.values[i]>th;size_t actual=hue_u64_gt(&u,n,th);if(actual!=expected){printf("mismatch u64_gt n=%zu expected=%zu got=%zu\n",n,expected,actual);return 1;}checks++;}
{size_t expected=0;for(size_t i=0;i<n;i++)expected+=u.values[i]<=th;size_t actual=hue_u64_le(&u,n,th);if(actual!=expected){printf("mismatch u64_le n=%zu expected=%zu got=%zu\n",n,expected,actual);return 1;}checks++;}
{size_t expected=0;for(size_t i=0;i<n;i++)expected+=u.values[i]<th;size_t actual=hue_u64_lt(&u,n,th);if(actual!=expected){printf("mismatch u64_lt n=%zu expected=%zu got=%zu\n",n,expected,actual);return 1;}checks++;}
{size_t expected=0;for(size_t i=0;i<n;i++)expected+=u.values[i]==th;size_t actual=hue_u64_eq(&u,n,th);if(actual!=expected){printf("mismatch u64_eq n=%zu expected=%zu got=%zu\n",n,expected,actual);return 1;}checks++;}
{size_t expected=0;for(size_t i=0;i<n;i++)expected+=u.values[i]!=th;size_t actual=hue_u64_ne(&u,n,th);if(actual!=expected){printf("mismatch u64_ne n=%zu expected=%zu got=%zu\n",n,expected,actual);return 1;}checks++;}
{size_t expected=0;for(size_t i=0;i<n;i++)expected+=s.values[i]>=sh;size_t actual=hue_i64_ge(&s,n,sh);if(actual!=expected){printf("mismatch i64_ge n=%zu expected=%zu got=%zu\n",n,expected,actual);return 1;}checks++;}
{size_t expected=0;for(size_t i=0;i<n;i++)expected+=s.values[i]>sh;size_t actual=hue_i64_gt(&s,n,sh);if(actual!=expected){printf("mismatch i64_gt n=%zu expected=%zu got=%zu\n",n,expected,actual);return 1;}checks++;}
{size_t expected=0;for(size_t i=0;i<n;i++)expected+=s.values[i]<=sh;size_t actual=hue_i64_le(&s,n,sh);if(actual!=expected){printf("mismatch i64_le n=%zu expected=%zu got=%zu\n",n,expected,actual);return 1;}checks++;}
{size_t expected=0;for(size_t i=0;i<n;i++)expected+=s.values[i]<sh;size_t actual=hue_i64_lt(&s,n,sh);if(actual!=expected){printf("mismatch i64_lt n=%zu expected=%zu got=%zu\n",n,expected,actual);return 1;}checks++;}
{size_t expected=0;for(size_t i=0;i<n;i++)expected+=s.values[i]==sh;size_t actual=hue_i64_eq(&s,n,sh);if(actual!=expected){printf("mismatch i64_eq n=%zu expected=%zu got=%zu\n",n,expected,actual);return 1;}checks++;}
{size_t expected=0;for(size_t i=0;i<n;i++)expected+=s.values[i]!=sh;size_t actual=hue_i64_ne(&s,n,sh);if(actual!=expected){printf("mismatch i64_ne n=%zu expected=%zu got=%zu\n",n,expected,actual);return 1;}checks++;}
}}printf("checks=%zu\n",checks);return 0;}