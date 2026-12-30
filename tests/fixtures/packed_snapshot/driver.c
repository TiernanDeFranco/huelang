#include <stdint.h>
#include <stddef.h>
#include <string.h>
typedef struct { uint64_t slot; uint32_t generation; } Key;
typedef struct { uint16_t a; int16_t b; float c; double d; } Mixed;
typedef struct { Key source,target; Mixed mixed,mixed_target; uint32_t output[4]; } State;
extern int32_t capture(State*);
extern int32_t borrow_capture(State*);
_Static_assert(sizeof(Key)==16 && sizeof(Mixed)==16,"fixture layout");
int32_t check_snapshots(void) {
    State s; unsigned char key[16],mixed[16];
    memset(&s,0xA5,sizeof(s));
    s.source.slot=1200;s.source.generation=2;
    s.mixed.a=65000;s.mixed.b=-12345;s.mixed.c=-2.5f;s.mixed.d=3.25;
    memcpy(key,&s.source,16);memcpy(mixed,&s.mixed,16);
    int32_t result=capture(&s);if(result)return result;
    if(memcmp(&s.target,key,16)||memcmp(&s.mixed_target,mixed,16))return 10;
    if(s.output[2]!=123||s.output[0]!=0xA5A5A5A5u||s.source.slot!=99||s.source.generation!=0)return 11;
    memcpy(key,&s.source,16);result=borrow_capture(&s);if(result)return result;
    if(memcmp(&s.target,key,16)||s.source.slot!=88)return 12;
    return 0;
}
