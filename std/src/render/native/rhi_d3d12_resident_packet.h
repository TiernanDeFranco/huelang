/* Native HCR1 DXIL compatibility check. PSV verifies actual stage and raw
 * descriptors, not arbitrary shader instructions or source record layout. */
#ifndef HUE_RHI_D3D12_RESIDENT_PACKET_H
#define HUE_RHI_D3D12_RESIDENT_PACKET_H
#include "rhi_resident_packet.h"
#include "rhi_d3d12_compute_packet.h"
static inline int hue_d3d12_resident_packet(const rhi_resident_packet_t *p){
    const uint8_t *code,*psv=NULL;size_t size,psv_size=0,starts[64],ends[64];uint32_t parts,dxil=0,seen=0;
    if(!p||p->backend!=RHI_RESIDENT_BACKEND_D3D12||!p->code||!p->binding_count||p->binding_count>RHI_RESIDENT_MAX_BINDINGS||!p->workgroup_size||p->workgroup_size>RHI_RESIDENT_MAX_WORKGROUP_SIZE)return 0;
    code=(const uint8_t*)p->code;size=p->code_bytes;
    if(size<32||size>8u*1024u*1024u||(size&3u)||memcmp(code,"DXBC",4)||hue_compute_le32(code+24)!=size)return 0;
    parts=hue_compute_le32(code+28);if(!parts||parts>64)return 0;
    size_t header=32u+4u*parts;if(header>size)return 0;
    for(uint32_t i=0;i<parts;++i){
        size_t at=hue_compute_le32(code+32u+4u*i);if(at%4||at<header||at>size-8)return 0;
        size_t n=hue_compute_le32(code+at+4);if(n>size-at-8)return 0;
        size_t end=at+8+n;for(uint32_t j=0;j<i;++j)if(at<ends[j]&&starts[j]<end)return 0;starts[i]=at;ends[i]=end;
        if(!memcmp(code+at,"DXIL",4)){if(++dxil!=1||n<24||hue_compute_le32(code+at+8)!=UINT32_C(0x00050060))return 0;}
        else if(!memcmp(code+at,"PSV0",4)){if(psv)return 0;psv=code+at+8;psv_size=n;}
    }
    if(dxil!=1||!psv||psv_size<60)return 0;
    size_t runtime=hue_compute_le32(psv);if((runtime!=48&&runtime!=52&&runtime!=60)||psv_size<12+runtime||psv[28]!=5||hue_compute_le32(psv+40)!=p->workgroup_size||hue_compute_le32(psv+44)!=1||hue_compute_le32(psv+48)!=1)return 0;
    if(runtime==60&&(hue_compute_le32(psv+56)||hue_compute_le32(psv+60)))return 0;
    uint32_t count=hue_compute_le32(psv+4+runtime),stride=hue_compute_le32(psv+8+runtime);
    if(count!=p->binding_count||stride!=24||psv_size-12-runtime<(size_t)count*stride)return 0;
    for(uint32_t i=0;i<count;++i){
        const uint8_t *row=psv+12+runtime+(size_t)i*stride;uint32_t slot=hue_compute_le32(row+8);
        if(slot>=count||(seen&(1u<<slot))||hue_compute_le32(row+4)||hue_compute_le32(row+12)!=slot||hue_compute_le32(row+20)||hue_compute_le32(row+16)!=11)return 0;
        uint32_t expected=p->bindings[slot].access==RHI_STORAGE_READ?4u:p->bindings[slot].access==(RHI_STORAGE_READ|RHI_STORAGE_WRITE)?7u:0u;
        if(!expected||hue_compute_le32(row)!=expected)return 0;seen|=1u<<slot;
    }
    return seen==(1u<<count)-1u;
}
#endif
