#ifndef HUE_METAL_ARTIFACT_WIRE_H
#define HUE_METAL_ARTIFACT_WIRE_H
#include "rhi_metal.h"
#include <string.h>
/* Native precompiled stage packet used only by Metal shader imports.
 * u32 header: magic, library_byte_count, nul-terminated entry_byte_count,
 * draw bytes, sixteen buffer minima, size slot count, sixteen size slots.
 * Entry and library follow, zero-padded separately to four bytes. */
#define HUE_METAL_DIRECT_MAGIC UINT32_C(0x31544d48) /* HMT1 */
#define HUE_METAL_NATIVE_MAGIC UINT32_C(0x31424d48) /* HMB1 */
#define HUE_METAL_HEADER_WORDS 37u
static int hue_metal_parse_stage(const uint32_t *words,size_t count,uint32_t magic,rhi_metal_shader_t *out) {
    if(!words||count<HUE_METAL_HEADER_WORDS||words[0]!=magic)return 0;
    size_t library=words[1],entry=words[2];
    if(library<4||library>16u*1024u*1024u||entry<2||entry>256||words[3]>RHI_MAX_PUSH_CONSTANTS||
       words[3]%4||words[20]>RHI_MAX_AUTO_BIND)return 0;
    size_t ew=(entry+3)/4,lw=(library+3)/4;
    if(count!=HUE_METAL_HEADER_WORDS+ew+lw)return 0;
    const unsigned char *name=(const unsigned char*)(words+HUE_METAL_HEADER_WORDS);
    const unsigned char *bytes=(const unsigned char*)(words+HUE_METAL_HEADER_WORDS+ew);
    if(name[entry-1]!=0||memcmp(bytes,"MTLB",4))return 0;
    for(size_t i=0;i<entry-1;++i)if(!((name[i]>='a'&&name[i]<='z')||(name[i]>='A'&&name[i]<='Z')||(name[i]>='0'&&name[i]<='9')||name[i]=='_'))return 0;
    memset(out,0,sizeof(*out));out->library=bytes;out->library_size=library;out->entry=(const char*)name;out->draw_size=words[3];
    for(size_t i=0;i<RHI_MAX_AUTO_BIND;++i)out->min_bytes[i]=words[4+i];
    out->sizes_count=words[20];
    for(size_t i=0;i<out->sizes_count;++i){if(words[21+i]>=RHI_MAX_AUTO_BIND)return 0;out->sizes_slots[i]=(uint8_t)words[21+i];}
    return 1;
}
static int hue_metal_attach_native(rhi_metal_shader_t *direct,const uint32_t*words,size_t count){
    if(!count)return 1;
    rhi_metal_shader_t native;
    if(!hue_metal_parse_stage(words,count,HUE_METAL_NATIVE_MAGIC,&native)||
       native.draw_size!=direct->draw_size||native.sizes_count!=direct->sizes_count||
       memcmp(native.min_bytes,direct->min_bytes,sizeof(native.min_bytes))||
       memcmp(native.sizes_slots,direct->sizes_slots,native.sizes_count))return 0;
    direct->bindless_library=native.library;direct->bindless_library_size=native.library_size;direct->bindless_entry=native.entry;
    return 1;
}
#endif
