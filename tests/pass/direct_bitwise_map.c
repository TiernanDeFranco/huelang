#include <stdint.h>
#include <stddef.h>
typedef struct { uint8_t values[67]; } Frame_u8;
extern int32_t probe_and8(Frame_u8 *, size_t, uint8_t);
static int test_and8(void) {
    for (size_t n=0; n<=65; n++) {
        for (uint64_t seed=0;seed<5;seed++) {
            Frame_u8 frame;
            uint8_t mask=(uint8_t)(UINT64_C(0xfedcba9876543210)+seed*UINT64_C(0x13579bdf1));
            for(size_t i=0;i<67;i++)
                frame.values[i]=(uint8_t)(UINT64_C(0x0123456789abcdef) + i*UINT64_C(0x89abcdef01234567)+seed);
            if(probe_and8(&frame,n,mask)!=7) return 0;
            for(size_t i=0;i<67;i++) {
                uint8_t old=(uint8_t)(UINT64_C(0x0123456789abcdef) + i*UINT64_C(0x89abcdef01234567)+seed);
                uint8_t expected=(i>0&&i<=n)?(uint8_t)(old & mask):old;
                if(frame.values[i]!=expected) return 0;
            }
        }
    }
    return 1;
}
typedef struct { uint16_t values[67]; } Frame_u16;
extern int32_t probe_or16(Frame_u16 *, size_t, uint16_t);
static int test_or16(void) {
    for (size_t n=0; n<=65; n++) {
        for (uint64_t seed=0;seed<5;seed++) {
            Frame_u16 frame;
            uint16_t mask=(uint16_t)(UINT64_C(0xfedcba9876543210)+seed*UINT64_C(0x13579bdf1));
            for(size_t i=0;i<67;i++)
                frame.values[i]=(uint16_t)(UINT64_C(0x0123456789abcdef) + i*UINT64_C(0x89abcdef01234567)+seed);
            if(probe_or16(&frame,n,mask)!=7) return 0;
            for(size_t i=0;i<67;i++) {
                uint16_t old=(uint16_t)(UINT64_C(0x0123456789abcdef) + i*UINT64_C(0x89abcdef01234567)+seed);
                uint16_t expected=(i>0&&i<=n)?(uint16_t)(old | mask):old;
                if(frame.values[i]!=expected) return 0;
            }
        }
    }
    return 1;
}
typedef struct { uint32_t values[67]; } Frame_u32;
extern int32_t probe_xor32(Frame_u32 *, size_t, uint32_t);
static int test_xor32(void) {
    for (size_t n=0; n<=65; n++) {
        for (uint64_t seed=0;seed<5;seed++) {
            Frame_u32 frame;
            uint32_t mask=(uint32_t)(UINT64_C(0xfedcba9876543210)+seed*UINT64_C(0x13579bdf1));
            for(size_t i=0;i<67;i++)
                frame.values[i]=(uint32_t)(UINT64_C(0x0123456789abcdef) + i*UINT64_C(0x89abcdef01234567)+seed);
            if(probe_xor32(&frame,n,mask)!=7) return 0;
            for(size_t i=0;i<67;i++) {
                uint32_t old=(uint32_t)(UINT64_C(0x0123456789abcdef) + i*UINT64_C(0x89abcdef01234567)+seed);
                uint32_t expected=(i>0&&i<=n)?(uint32_t)(old ^ mask):old;
                if(frame.values[i]!=expected) return 0;
            }
        }
    }
    return 1;
}
typedef struct { uint64_t values[67]; } Frame_u64;
extern int32_t probe_xor64(Frame_u64 *, size_t, uint64_t);
static int test_xor64(void) {
    for (size_t n=0; n<=65; n++) {
        for (uint64_t seed=0;seed<5;seed++) {
            Frame_u64 frame;
            uint64_t mask=(uint64_t)(UINT64_C(0xfedcba9876543210)+seed*UINT64_C(0x13579bdf1));
            for(size_t i=0;i<67;i++)
                frame.values[i]=(uint64_t)(UINT64_C(0x0123456789abcdef) + i*UINT64_C(0x89abcdef01234567)+seed);
            if(probe_xor64(&frame,n,mask)!=7) return 0;
            for(size_t i=0;i<67;i++) {
                uint64_t old=(uint64_t)(UINT64_C(0x0123456789abcdef) + i*UINT64_C(0x89abcdef01234567)+seed);
                uint64_t expected=(i>0&&i<=n)?(uint64_t)(old ^ mask):old;
                if(frame.values[i]!=expected) return 0;
            }
        }
    }
    return 1;
}

typedef struct { float x[67], speed[67]; } FloatFrame;
extern int32_t probe_float(FloatFrame *, size_t);
static int test_float(void) {
    for(size_t n=0;n<=65;n++) {
        FloatFrame f;
        for(size_t i=0;i<67;i++) {
            f.x[i]=(float)i*0.25f;
            f.speed[i]=(float)(i%13)*0.125f;
        }
        if(probe_float(&f,n)!=7) return 0;
        for(size_t i=0;i<67;i++) {
            float old=(float)i*0.25f;
            float speed=(float)(i%13)*0.125f;
            float expected=(i>0&&i<=n)?old+speed:old;
            if(f.x[i]!=expected||f.speed[i]!=speed) return 0;
        }
    }
    return 1;
}
int32_t run_bitwise_tests(void) { return test_and8() && test_or16() && test_xor32() && test_xor64() && test_float() ? 0 : 1; }
