/* Bounded, locale-independent IEEE decimal conversion.
 * The exact binary rational is represented as decimal digits, then rounded
 * to round-trip precision (9 significant digits for binary32, 17 for binary64).
 * No heap, printf/locale state, libc formatting, or NUL requirement. */
#include <stdint.h>
#include <stddef.h>
#include <string.h>
#include <float.h>
_Static_assert(FLT_RADIX==2 && FLT_MANT_DIG==24 && FLT_MAX_EXP==128, "IEEE binary32 properties");
_Static_assert(DBL_MANT_DIG==53 && DBL_MAX_EXP==1024, "IEEE binary64 properties");
_Static_assert(sizeof(float)==sizeof(uint32_t), "IEEE binary32 layout");
_Static_assert(sizeof(double)==sizeof(uint64_t), "IEEE binary64 layout");

static uint64_t copy_result(const char *text, unsigned count, uint8_t *out, uint64_t capacity) {
    if ((uint64_t)count > capacity) return 0;
    for (unsigned i=0;i<count;i++) out[i]=(uint8_t)text[i];
    return count;
}
static void append_exponent(char *text,unsigned *count,int exponent) {
    text[(*count)++]='e';
    if(exponent<0){text[(*count)++]='-';exponent=-exponent;}
    else text[(*count)++]='+';
    char reverse[4];unsigned n=0;
    do{reverse[n++]=(char)('0'+exponent%10);exponent/=10;}while(exponent);
    while(n)text[(*count)++]=reverse[--n];
}
static uint64_t format_binary(uint64_t bits,unsigned frac_bits,unsigned exp_bits,
                              int bias,unsigned precision,uint8_t *out,uint64_t capacity){
    uint64_t frac_mask=(UINT64_C(1)<<frac_bits)-1;
    uint64_t exp_mask=(UINT64_C(1)<<exp_bits)-1;
    uint64_t exponent=(bits>>frac_bits)&exp_mask;
    uint64_t fraction=bits&frac_mask;
    unsigned negative=(unsigned)(bits>>(frac_bits+exp_bits))&1u;
    char text[40];unsigned count=0;
    if(exponent==exp_mask){
        if(fraction)return copy_result("NaN",3,out,capacity);
        if(negative)return copy_result("-inf",4,out,capacity);
        return copy_result("inf",3,out,capacity);
    }
    if(negative)text[count++]='-';
    if(!exponent&&!fraction){text[count++]='0';return copy_result(text,count,out,capacity);}
    uint64_t mantissa=exponent?fraction|(UINT64_C(1)<<frac_bits):fraction;
    int exp2=(exponent?(int)exponent-bias:1-bias)-(int)frac_bits;
    /* Each limb holds nine decimal digits. Batch exponents using 5^12 or
       2^29; (10^9-1) * factor + carry is below 2^64. 90 limbs hold every
       finite binary64 exact rational numerator, including subnormals. */
    const uint64_t base=UINT64_C(1000000000);
    uint32_t decimal[90];unsigned len=0;
    do{decimal[len++]=(uint32_t)(mantissa%base);mantissa/=base;}while(mantissa);
    int scale=exp2<0?-exp2:0;
    int steps=exp2<0?-exp2:exp2;
    int batch=exp2<0?12:29;
    uint32_t batch_factor=exp2<0?244140625u:536870912u;
    while(steps){
        uint32_t factor=batch_factor;
        if(steps<batch){
            factor=1;
            for(int i=0;i<steps;i++)factor*=exp2<0?5u:2u;
            steps=0;
        }else steps-=batch;
        uint64_t carry=0;
        for(unsigned i=0;i<len;i++){
            uint64_t v=(uint64_t)decimal[i]*factor+carry;
            decimal[i]=(uint32_t)(v%base);carry=v/base;
        }
        if(carry){if(len>=sizeof decimal/sizeof *decimal)return 0;decimal[len++]=(uint32_t)carry;}
    }
    uint32_t top=decimal[len-1],divisor=1;
    unsigned top_digits=1;
    while(top/divisor>=10){divisor*=10;top_digits++;}
    unsigned digits=(len-1)*9+top_digits;
    int exp10=(int)digits-1-scale;
    uint8_t sig[17];
    unsigned significant=digits<precision?digits:precision;
    unsigned seen=0,first_discarded=0,lower_nonzero=0,have_discarded=0;
    /* Extract significant digits and the exact rounding witness directly.
       Once the first discarded digit is known, remaining limbs need only
       a nonzero test. */
    for(unsigned limb=len;limb>0;limb--){
        uint32_t v=decimal[limb-1],d=limb==len?divisor:100000000u;
        if(have_discarded){if(v)lower_nonzero=1;continue;}
        while(d){
            unsigned digit=v/d; v%=d; d/=10;
            if(seen<significant)sig[seen++]=(uint8_t)digit;
            else{first_discarded=digit;lower_nonzero=(v!=0);have_discarded=1;break;}
        }
    }
    if(digits>significant){
        unsigned round=first_discarded>5 ||
            (first_discarded==5 && (lower_nonzero || (sig[significant-1]&1u)));
        if(round){
            unsigned i=significant;
            while(i&&sig[i-1]==9){sig[i-1]=0;i--;}
            if(i)sig[i-1]++;
            else{sig[0]=1;exp10++;}
        }
    }
    while(significant>1&&!sig[significant-1])significant--;
    if(exp10>=-4&&exp10<(int)precision){
        if(exp10<0){
            text[count++]='0';text[count++]='.';
            for(int i=-1;i>exp10;i--)text[count++]='0';
            for(unsigned i=0;i<significant;i++)text[count++]=(char)('0'+sig[i]);
        }else{
            unsigned integer_digits=(unsigned)exp10+1;
            for(unsigned i=0;i<integer_digits;i++)text[count++]=(char)('0'+(i<significant?sig[i]:0));
            if(significant>integer_digits){
                text[count++]='.';
                for(unsigned i=integer_digits;i<significant;i++)text[count++]=(char)('0'+sig[i]);
            }
        }
    }else{
        text[count++]=(char)('0'+sig[0]);
        if(significant>1){
            text[count++]='.';
            for(unsigned i=1;i<significant;i++)text[count++]=(char)('0'+sig[i]);
        }
        append_exponent(text,&count,exp10);
    }
    return copy_result(text,count,out,capacity);
}
uint64_t hue_fmt_float32(float value,uint8_t *out,uint64_t capacity){
    uint32_t bits;memcpy(&bits,&value,sizeof bits);return format_binary(bits,23,8,127,9,out,capacity);
}
uint64_t hue_fmt_float64(double value,uint8_t *out,uint64_t capacity){
    uint64_t bits;memcpy(&bits,&value,sizeof bits);return format_binary(bits,52,11,1023,17,out,capacity);
}
