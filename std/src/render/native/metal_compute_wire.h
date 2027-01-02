#ifndef HUE_METAL_COMPUTE_WIRE_H
#define HUE_METAL_COMPUTE_WIRE_H
#include "rhi_metal.h"
#include <string.h>
#define HUE_METAL_COMPUTE_GROUPS 65535u
#define HUE_METAL_COMPUTE_WIDTH 256u
#define HUE_METAL_COMPUTE_ELEMENTS (16u*1024u*1024u)
/* Shared HMC1 fixed-map native artifact validation, slots 0/1/29/30. */
static inline int hue_metal_parse_compute(const uint32_t*words,size_t bytes,uint32_t width,rhi_metal_shader_t*out){
    if(!words||!out||bytes<20||bytes%4||words[0]!=UINT32_C(0x31434d48)||words[3]!=width||words[4])return 0;
    if(!width||width>HUE_METAL_COMPUTE_WIDTH)return 0;
    size_t library=words[1],entry=words[2];
    if(library<4||library>16u*1024u*1024u||entry<2||entry>256)return 0;
    size_t ew=(entry+3)/4,lw=(library+3)/4;
    if(bytes/4!=5+ew+lw)return 0;
    const unsigned char*name=(const unsigned char*)(words+5);
    const unsigned char*lib=(const unsigned char*)(words+5+ew);
    if(name[entry-1]!=0||memcmp(lib,"MTLB",4))return 0;
    for(size_t i=0;i<entry-1;++i)if(!((name[i]>='a'&&name[i]<='z')||(name[i]>='A'&&name[i]<='Z')||
        (name[i]>='0'&&name[i]<='9')||name[i]=='_'))return 0;
    for(size_t i=entry;i<ew*4;++i)if(name[i])return 0;
    for(size_t i=library;i<lw*4;++i)if(lib[i])return 0;
    memset(out,0,sizeof(*out));out->library=lib;out->library_size=library;out->entry=(const char*)name;
    return 1;
}
#endif
