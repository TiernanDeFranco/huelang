/* Exact bounded decimal -> IEEE binary conversion. No allocation, floating
   arithmetic, locale, or dependence on the current FP rounding mode.
   Fixed-size integers contain at most 4096 decimal input digits plus the
   binary alignment required for a finite binary64 result. */
#include <stdint.h>
#include <stddef.h>
#include <string.h>
#include <float.h>
_Static_assert(sizeof(float)==4 && sizeof(double)==8 && FLT_RADIX==2 && FLT_MANT_DIG==24 && DBL_MANT_DIG==53 && FLT_MAX_EXP==128 && DBL_MAX_EXP==1024, "IEEE binary32 and binary64 required");
#define LIMBS 544u
#define INPUT_MAX 4096u
enum { OK=0, INVALID=1, OVERFLOW=2, LIMIT=3, TOO_LONG=4 };
typedef struct { uint32_t v[LIMBS]; size_t n; } Big;
static void trim(Big *a){while(a->n&&!a->v[a->n-1])--a->n;}
static void set(Big *a,uint32_t n){a->n=n?1:0;if(n)a->v[0]=n;}
static int muladd(Big *a,uint32_t m,uint32_t add){
    uint64_t carry=add;
    for(size_t i=0;i<a->n;i++){
        uint64_t p=(uint64_t)a->v[i]*m+carry;
        a->v[i]=(uint32_t)p;carry=p>>32;
    }
    if(carry){if(a->n==LIMBS)return 0;a->v[a->n++]=(uint32_t)carry;}
    return 1;
}
static unsigned bitlen(const Big *a){
    if(!a->n)return 0;
    uint32_t t=a->v[a->n-1];unsigned n=0;
    while(t){t>>=1;n++;}
    return (unsigned)((a->n-1)*32)+n;
}
static int cmp(const Big *a,const Big *b){
    if(a->n!=b->n)return a->n>b->n?1:-1;
    for(size_t i=a->n;i>0;i--){
        if(a->v[i-1]!=b->v[i-1])return a->v[i-1]>b->v[i-1]?1:-1;
    }
    return 0;
}
/* In-place left shift from high to low; all reads remain within old live words. */
static int shl(Big *a,unsigned shift){
    if(!a->n||!shift)return 1;
    size_t old=a->n,words=shift/32;unsigned bits=shift%32;
    if(words>LIMBS-old||(bits&&old+words==LIMBS))return 0;
    size_t n=old+words+(bits?1:0);
    if(n>LIMBS)return 0;
    for(size_t i=n;i>words;i--){
        size_t j=i-1-words;
        uint32_t low=j<old?(uint32_t)(a->v[j]<<bits):0;
        uint32_t high=bits&&j>0&&j-1<old?a->v[j-1]>>(32-bits):0;
        a->v[i-1]=low|high;
    }
    for(size_t i=0;i<words;i++)a->v[i]=0;
    a->n=n;trim(a);return 1;
}
static void shr1(Big *a){
    uint32_t carry=0;
    for(size_t i=a->n;i>0;i--){
        uint32_t v=a->v[i-1];a->v[i-1]=(v>>1)|carry;carry=v<<31;
    }
    trim(a);
}
/* a >= b. Unsigned limbs and a widened borrow avoid signed overflow. */
static void sub(Big *a,const Big *b){
    uint64_t borrow=0;
    for(size_t i=0;i<a->n;i++){
        uint64_t left=a->v[i],right=(i<b->n?(uint64_t)b->v[i]:0)+borrow;
        a->v[i]=(uint32_t)(left-right);borrow=left<right;
    }
    trim(a);
}
/* Produce floor(a/b) and leave exact remainder in a. */
static int quotient(Big *a,const Big *b,uint64_t *q){
    *q=0;
    int shift=(int)bitlen(a)-(int)bitlen(b);
    if(shift<0)return 1;
    if(shift>=64)return 0;
    Big probe;probe.n=b->n;memcpy(probe.v,b->v,b->n*sizeof(uint32_t));
    if(!shl(&probe,(unsigned)shift))return 0;
    for(int i=shift;i>=0;i--){
        if(cmp(a,&probe)>=0){sub(a,&probe);*q|=UINT64_C(1)<<i;}
        shr1(&probe);
    }
    return 1;
}
static int digit(uint8_t ch){return ch>=48&&ch<=57;}
typedef struct{
    size_t start,end;
    int negative, exponent, significant;
} Lexeme;
static int lexical(const uint8_t *p,size_t n,Lexeme *r){
    size_t i=0;
    r->negative=p[i]==45;
    if(r->negative)++i;
    if(i==n)return 0;
    r->start=i;
    if(!digit(p[i]))return 0;
    if(p[i]==48){++i;if(i<n&&digit(p[i]))return 0;}
    else while(i<n&&digit(p[i]))++i;
    int frac=0;
    if(i<n&&p[i]==46){
        ++i;size_t start=i;
        while(i<n&&digit(p[i]))++i;
        if(i==start)return 0;
        frac=(int)(i-start);
    }
    r->end=i;
    int exp=0;
    if(i<n&&(p[i]==101||p[i]==69)){
        ++i;int neg=0;
        if(i<n&&(p[i]==43||p[i]==45)){neg=p[i]==45;++i;}
        size_t start=i;
        while(i<n&&digit(p[i])){
            if(exp<100000){exp=exp*10+(p[i]-48);if(exp>100000)exp=100000;}
            ++i;
        }
        if(i==start)return 0;
        if(neg)exp=-exp;
    }
    if(i!=n)return 0;
    r->exponent=exp-frac;
    r->significant=0;
    for(i=r->start;i<r->end;i++){
        if(p[i]==46)continue;
        if(r->significant||p[i]!=48)r->significant++;
    }
    return 1;
}
static int32_t convert(const uint8_t *p,uint64_t n,unsigned width,uint64_t *raw){
    *raw=0;
    if(n>INPUT_MAX)return TOO_LONG;
    if(!n)return INVALID;
    Lexeme lex;
    if(!lexical(p,(size_t)n,&lex))return INVALID;
    const uint64_t sign=lex.negative?UINT64_C(1)<<(width-1):0;
    if(!lex.significant){*raw=sign;return OK;}
    int order=lex.significant-1+lex.exponent;
    if(order>(width==64?308:38))return OVERFLOW;
    if(order<(width==64?-324:-46)){*raw=sign;return OK;}
    const int mant=width==64?52:23;
    const int emin=width==64?-1022:-126;
    const int emax=width==64?1023:127;
    const int min_quantum=emin-mant;
    const int bias=emax;
    Big a,b;
    set(&a,0);set(&b,1);
    for(size_t i=lex.start;i<lex.end;i++){
        if(p[i]==46)continue;
        if(!muladd(&a,10,p[i]-48))return LIMIT;
    }
    // a/b times 2^exponent is exactly the input rational.
    int e=lex.exponent;
    if(e>=0){for(int i=0;i<e;i++)if(!muladd(&a,5,0))return LIMIT;}
    else {for(int i=0;i< -e;i++)if(!muladd(&b,5,0))return LIMIT;}
    int k=(int)bitlen(&a)-(int)bitlen(&b);
    Big probe;
    if(k>=0){
        probe.n=b.n;memcpy(probe.v,b.v,b.n*sizeof(uint32_t));
        if(!shl(&probe,(unsigned)k))return LIMIT;
        if(cmp(&a,&probe)<0)k--;
    }else{
        probe.n=a.n;memcpy(probe.v,a.v,a.n*sizeof(uint32_t));
        if(!shl(&probe,(unsigned)-k))return LIMIT;
        if(cmp(&probe,&b)<0)k--;
    }
    int E=k+e; // floor(log2(value))
    if(E>emax)return OVERFLOW;
    if(E<min_quantum-1){*raw=sign;return OK;}
    int quantum=E>=emin?E-mant:min_quantum;
    int scale=e-quantum;
    if(scale>=0){if(!shl(&a,(unsigned)scale))return LIMIT;}
    else if(!shl(&b,(unsigned)-scale))return LIMIT;
    uint64_t q;
    if(!quotient(&a,&b,&q))return LIMIT;
    if(!shl(&a,1))return LIMIT;
    int half=cmp(&a,&b);
    if(half>0||(half==0&&(q&1)))q++;
    const uint64_t unit=UINT64_C(1)<<mant;
    if(E<emin){*raw=sign|q;return OK;} // rounded subnormal may become min normal
    if(q==(unit<<1)){q>>=1;E++;if(E>emax)return OVERFLOW;}
    if(q<unit||q>=(unit<<1))return LIMIT;
    *raw=sign|((uint64_t)(E+bias)<<mant)|(q-unit);
    return OK;
}
int32_t hue_json_float64(const uint8_t *bytes,uint64_t len,double *out){
    uint64_t bits=0;int32_t status=convert(bytes,len,64,&bits);
    memcpy(out,&bits,sizeof(bits));return status;
}
int32_t hue_json_float32(const uint8_t *bytes,uint64_t len,float *out){
    uint64_t bits=0;int32_t status=convert(bytes,len,32,&bits);
    uint32_t small=(uint32_t)bits;memcpy(out,&small,sizeof(small));return status;
}
