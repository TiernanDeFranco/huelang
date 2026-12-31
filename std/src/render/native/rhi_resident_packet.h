/* HCR1 wire envelope. The trusted compiler validates actual shader types,
 * bounds and independent writes; this parser only checks the structural ABI.
 * A selected native provider must additionally check bytecode/reflection and
 * every live binding. A layout hash is NOT a proof of arbitrary raw code. */
#ifndef HUE_RHI_RESIDENT_PACKET_H
#define HUE_RHI_RESIDENT_PACKET_H
#include "rhi.h"
#include <string.h>
#define RHI_RESIDENT_PACKET_MAGIC 0x31524348u
#define RHI_RESIDENT_PACKET_SCHEMA 1u
#define RHI_RESIDENT_BACKEND_VULKAN 1u
#define RHI_RESIDENT_BACKEND_D3D12 2u
#define RHI_RESIDENT_MAX_STAGE_WORDS (2u*1024u*1024u)
#define RHI_RESIDENT_HEADER_WORDS 8u
#define RHI_RESIDENT_BINDING_WORDS 7u

typedef struct rhi_resident_binding {
    uint32_t slot,access,stride,count,min_bytes;
    uint64_t layout_id;
} rhi_resident_binding_t;
typedef struct rhi_resident_packet {
    uint32_t backend,workgroup_size,extent,group_count,binding_count;
    rhi_resident_binding_t bindings[RHI_RESIDENT_MAX_BINDINGS];
    const uint32_t *code;
    size_t code_bytes;
} rhi_resident_packet_t;

static inline rhi_result_t rhi_resident_parse_packet(const uint32_t *words,size_t bytes,rhi_resident_packet_t *out)
{
    rhi_resident_packet_t value;
    size_t header;
    uint32_t i,writable=0,code_words;
    if(!out)return RHI_ERROR_INVALID_ARGUMENT;
    memset(out,0,sizeof *out);
    memset(&value,0,sizeof value);
    if(!words||((uintptr_t)words&3u)||bytes<RHI_RESIDENT_HEADER_WORDS*sizeof(uint32_t)||(bytes&3u))
        return RHI_ERROR_INVALID_ARGUMENT;
    if(words[0]!=RHI_RESIDENT_PACKET_MAGIC||words[1]!=RHI_RESIDENT_PACKET_SCHEMA||words[7])
        return RHI_ERROR_INVALID_ARGUMENT;
    value.backend=words[2];
    if(value.backend!=RHI_RESIDENT_BACKEND_VULKAN&&value.backend!=RHI_RESIDENT_BACKEND_D3D12)return RHI_ERROR_UNSUPPORTED;
    value.workgroup_size=words[3];value.extent=words[4];value.binding_count=words[5];code_words=words[6];
    if(!value.workgroup_size||value.workgroup_size>RHI_RESIDENT_MAX_WORKGROUP_SIZE||
       !value.extent||value.extent>RHI_RESIDENT_MAX_INVOCATIONS||
       !value.binding_count||value.binding_count>RHI_RESIDENT_MAX_BINDINGS||
       code_words<5u||code_words>RHI_RESIDENT_MAX_STAGE_WORDS)
        return RHI_ERROR_INVALID_ARGUMENT;
    value.group_count=1u+(value.extent-1u)/value.workgroup_size;
    if(value.group_count>RHI_RESIDENT_MAX_GROUPS)return RHI_ERROR_LIMIT;
    /* All factors are capped above; compare in words without unchecked
     * addition or multiplication on caller-controlled values. */
    header=RHI_RESIDENT_HEADER_WORDS+(size_t)value.binding_count*RHI_RESIDENT_BINDING_WORDS;
    if(bytes/4u<header||(size_t)code_words!=bytes/4u-header)
        return RHI_ERROR_INVALID_ARGUMENT;
    for(i=0;i<value.binding_count;++i){
        const uint32_t *row=words+RHI_RESIDENT_HEADER_WORDS+(size_t)i*RHI_RESIDENT_BINDING_WORDS;
        rhi_resident_binding_t *b=&value.bindings[i];
        b->slot=row[0];b->access=row[1];b->stride=row[2];b->count=row[3];b->min_bytes=row[4];
        b->layout_id=(uint64_t)row[5]|((uint64_t)row[6]<<32);
        if(b->slot!=i||(b->access!=RHI_STORAGE_READ&&b->access!=(RHI_STORAGE_READ|RHI_STORAGE_WRITE))||
           !b->stride||(b->stride&3u)||!b->count||!b->min_bytes||
           (uint64_t)b->stride*b->count!=b->min_bytes||b->min_bytes>RHI_RESIDENT_MAX_STORAGE_BYTES)
            return RHI_ERROR_INVALID_ARGUMENT;
        if(b->access&RHI_STORAGE_WRITE){
            if(b->count<value.extent)return RHI_ERROR_INVALID_ARGUMENT;
            ++writable;
        }
    }
    if(!writable)return RHI_ERROR_INVALID_ARGUMENT;
    value.code=words+header;value.code_bytes=(size_t)code_words*4u;
    if(value.backend==RHI_RESIDENT_BACKEND_VULKAN){if(value.code[0]!=0x07230203u)return RHI_ERROR_INVALID_ARGUMENT;}
    else if(code_words<8||value.code[0]!=0x43425844u||value.code[6]!=value.code_bytes)return RHI_ERROR_INVALID_ARGUMENT;
    *out=value;return RHI_OK;
}
#endif
