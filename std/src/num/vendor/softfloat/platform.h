#if defined(__BYTE_ORDER__) && __BYTE_ORDER__ == __ORDER_LITTLE_ENDIAN__
#define LITTLEENDIAN 1
#elif defined(__BYTE_ORDER__) && __BYTE_ORDER__ == __ORDER_BIG_ENDIAN__
/* SoftFloat selects big endian when LITTLEENDIAN is absent. */
#elif defined(_WIN32)
#define LITTLEENDIAN 1
#else
#error Hue SoftFloat requires a known byte order
#endif
#define INLINE static inline
#define SOFTFLOAT_FAST_INT64 1
#define INLINE_LEVEL 5
