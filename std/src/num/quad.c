#include <stdint.h>
#include <stdbool.h>
#include "vendor/softfloat/unity.h"
struct F128 { uint64_t lo, hi; };
_Static_assert(sizeof(struct F128)==16,"invalid binary128 limb layout");
_Static_assert(sizeof(double)==8,"Hue f64 requires IEEE binary64");
static float128_t get(struct F128 x){
#ifdef LITTLEENDIAN
    return (float128_t){{x.lo,x.hi}};
#else
    return (float128_t){{x.hi,x.lo}};
#endif
}
static struct F128 put(float128_t x){
#ifdef LITTLEENDIAN
    return (struct F128){x.v[0],x.v[1]};
#else
    return (struct F128){x.v[1],x.v[0]};
#endif
}
struct F128 hue_quad_from_f64(double x){
    union {double f; uint64_t u;} v={.f=x};
    return put(hue_sf_f64_to_f128((float64_t){v.u}));
}
double hue_quad_to_f64(struct F128 x){
    union {double f; uint64_t u;} v={.u=hue_sf_f128_to_f64(get(x)).v};
    return v.f;
}
struct F128 hue_quad_add(struct F128 a,struct F128 b){return put(hue_sf_f128_add(get(a),get(b)));}
struct F128 hue_quad_sub(struct F128 a,struct F128 b){return put(hue_sf_f128_sub(get(a),get(b)));}
struct F128 hue_quad_mul(struct F128 a,struct F128 b){return put(hue_sf_f128_mul(get(a),get(b)));}
struct F128 hue_quad_div(struct F128 a,struct F128 b){return put(hue_sf_f128_div(get(a),get(b)));}
uint8_t hue_quad_eq(struct F128 a,struct F128 b){return hue_sf_f128_eq(get(a),get(b));}
uint8_t hue_quad_lt(struct F128 a,struct F128 b){return hue_sf_f128_lt(get(a),get(b));}
