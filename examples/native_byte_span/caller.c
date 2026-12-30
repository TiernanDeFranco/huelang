#include <stdint.h>
extern int32_t inspect_bytes(const uint8_t *data,uint64_t size);
extern void *create_text(const uint8_t *data,uint64_t size,int32_t marker);
extern int32_t read_text(const void *owner);
extern void destroy_text(void *owner);
int32_t run_checks(void) {
    const uint8_t valid[]={0x41,0,0xc3,0xa9,0x5a};
    const uint8_t malformed[]={0x41,0xc0,0xaf};
    const uint8_t empty[]={0};
    if(inspect_bytes(valid,sizeof valid)!=42)return 1;
    if(inspect_bytes(malformed,sizeof malformed)!=-1)return 2;
    if(inspect_bytes(empty,0)!=0)return 3;
    void *owner=create_text(valid,sizeof valid,77);
    if(!owner)return 4;
    int32_t marker=read_text(owner);
    destroy_text(owner);
    if(marker!=77)return 5;
    if(create_text(malformed,sizeof malformed,77))return 6;
    return 0;
}
