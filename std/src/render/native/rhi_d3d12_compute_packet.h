/* Private prepared-map wire gate. HDC1 is the trusted compiler-produced
 * fixed map, not an authorization mechanism for arbitrary shader programs.
 * Validate all lengths and actual DXIL/PSV compatibility metadata before
 * asking D3D12 to validate and create a compute pipeline. */
#ifndef HUE_RHI_D3D12_COMPUTE_PACKET_H
#define HUE_RHI_D3D12_COMPUTE_PACKET_H
#include <stddef.h>
#include <stdint.h>
#include <string.h>

typedef struct hue_d3d12_compute_packet {
    const uint8_t *code;
    size_t size;
} hue_d3d12_compute_packet_t;

static inline uint32_t hue_compute_le32(const uint8_t *p){
    return (uint32_t)p[0]|((uint32_t)p[1]<<8)|((uint32_t)p[2]<<16)|((uint32_t)p[3]<<24);
}
static inline int hue_d3d12_compute_packet(const uint32_t *words,size_t bytes,uint32_t width,
                                           hue_d3d12_compute_packet_t *out){
    const uint8_t *packet=(const uint8_t*)words,*code,*psv=NULL;
    size_t size,header,psv_size=0,starts[64],ends[64];
    uint32_t parts,dxil=0;
    if(out)memset(out,0,sizeof *out);
    if(!out||!packet||bytes<20||bytes%4||!width||width>256||
       hue_compute_le32(packet)!=UINT32_C(0x31434448)||hue_compute_le32(packet+8)!=width||
       hue_compute_le32(packet+12)!=1||hue_compute_le32(packet+16)!=0)return 0;
    size=hue_compute_le32(packet+4);code=packet+20;
    if(size!=bytes-20||size<32||size>8u*1024u*1024u||memcmp(code,"DXBC",4)||
       hue_compute_le32(code+24)!=size)return 0;
    parts=hue_compute_le32(code+28);
    if(!parts||parts>64)return 0;
    header=32u+4u*parts;
    if(header>size)return 0;
    for(uint32_t i=0;i<parts;++i){
        size_t at=hue_compute_le32(code+32u+4u*i);
        if(at%4||at<header||at>size-8)return 0;
        size_t n=hue_compute_le32(code+at+4);
        if(n>size-at-8)return 0;
        size_t end=at+8+n;
        for(uint32_t j=0;j<i;++j)if(at<ends[j]&&starts[j]<end)return 0;
        starts[i]=at;ends[i]=end;
        if(!memcmp(code+at,"DXIL",4)){
            if(++dxil!=1||n<24||hue_compute_le32(code+at+8)!=UINT32_C(0x00050060))return 0;
        }else if(!memcmp(code+at,"PSV0",4)){
            if(psv)return 0;
            psv=code+at+8;psv_size=n;
        }
    }
    if(dxil!=1||!psv||psv_size<60)return 0;
    // Known additive DXC PSV runtime-info2/3/4 layouts. Thread-group
    // dimensions are the real compiled shader's metadata, not packet claims.
    size_t runtime=hue_compute_le32(psv);
    if((runtime!=48&&runtime!=52&&runtime!=60)||psv_size<12+runtime||
       psv[28]!=5||hue_compute_le32(psv+40)!=width||
       hue_compute_le32(psv+44)!=1||hue_compute_le32(psv+48)!=1)return 0;
    if(runtime==60&&(hue_compute_le32(psv+56)||hue_compute_le32(psv+60)))return 0;
    uint32_t count=hue_compute_le32(psv+4+runtime),stride=hue_compute_le32(psv+8+runtime);
    if(count<2||count>3||stride!=24||psv_size-12-runtime<(size_t)count*stride)return 0;
    uint32_t seen=0;
    for(uint32_t i=0;i<count;++i){
        const uint8_t *row=psv+12+runtime+(size_t)i*stride;
        if(hue_compute_le32(row+4)||hue_compute_le32(row+8)||hue_compute_le32(row+12)||hue_compute_le32(row+20))return 0;
        uint32_t type=hue_compute_le32(row),kind=hue_compute_le32(row+16),bit;
        if(type==2&&kind==13)bit=1;       /* CBV b0 */
        else if(type==4&&kind==11)bit=2;  /* raw SRV t0, may be optimized out */
        else if(type==7&&kind==11)bit=4;  /* raw UAV u0 */
        else return 0;
        if(seen&bit)return 0;
        seen|=bit;
    }
    if((seen&5)!=5)return 0;
    out->code=code;out->size=size;return 1;
}
#endif
