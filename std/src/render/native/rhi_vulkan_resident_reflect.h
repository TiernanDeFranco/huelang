/* Native reflection cross-check of the trusted compiler's HCR1 artifact.
 * NOT a validator of arbitrary shader instruction streams. */
#ifndef HUE_RV_RESIDENT_REFLECT_H
#define HUE_RV_RESIDENT_REFLECT_H
#include "rhi_resident_packet.h"
typedef struct rv_spv_id {const uint32_t *type;uint32_t n,op,flags,set,binding,stride,builtin,interfaces;uint32_t offset_mask[2],offsets[64];} rv_spv_id;
enum {RV_SPV_BLOCK=1,RV_SPV_NOWRITE=2,RV_SPV_SET=4,RV_SPV_BIND=8,RV_SPV_STRIDE=16,RV_SPV_BUILTIN=32};
static int rv_spv_leaf(const rv_spv_id *ids,uint32_t bound,uint32_t id,uint32_t *size,uint32_t *align){
    if(!id||id>=bound)return 0;const rv_spv_id *t=&ids[id];uint32_t n=1;
    if(t->flags||t->offset_mask[0]||t->offset_mask[1])return 0;
    if(t->op==23){if(t->n!=4||t->type[2]>=bound||!t->type[2]||t->type[3]<2||t->type[3]>4)return 0;n=t->type[3];t=&ids[t->type[2]];if(t->flags||t->offset_mask[0]||t->offset_mask[1])return 0;}
    if(!((t->op==21&&t->n==4&&t->type[2]==32&&t->type[3]<=1)||(t->op==22&&t->n==3&&t->type[2]==32)))return 0;
    *size=n*4;*align=n==3?16:*size;return 1;
}
static int rv_spv_layout(const rv_spv_id *ids,uint32_t bound,uint32_t id,uint32_t stride){
    if(!id||id>=bound)return 0;const rv_spv_id *t=&ids[id];uint32_t size,align;
    if(t->op!=30)return rv_spv_leaf(ids,bound,id,&size,&align)&&stride>=size&&stride%align==0;
    uint32_t end=0,max_align=4;if(t->n<3||t->n>66||t->flags)return 0;
    uint32_t members=t->n-2;for(uint32_t i=members;i<64;++i)if(t->offset_mask[i/32]&(1u<<(i%32)))return 0;
    for(uint32_t i=0;i<t->n-2;++i){uint32_t off=t->offsets[i];if(!(t->offset_mask[i/32]&(1u<<(i%32)))||!rv_spv_leaf(ids,bound,t->type[i+2],&size,&align)||off<end||off%align||off>stride||size>stride-off)return 0;end=off+size;if(align>max_align)max_align=align;}
    return end<=stride&&stride%max_align==0;
}
static int rv_resident_reflect(const rhi_resident_packet_t *p){
    const uint32_t *words=p->code;size_t total=p->code_bytes/4;uint32_t bound=words[3],entry=0,width=0,model=0,cap=0,seen=0,gid=0;int ok=0;if(words[1]!=0x00010600||words[4]||bound<2||bound>total||bound>32768)return 0;
    rv_spv_id *ids=calloc(bound,sizeof *ids);if(!ids)return 0;
#define ID(x) ((x)>0&&(x)<bound)
    for(size_t at=5;at<total;){const uint32_t *w=words+at;uint32_t n=w[0]>>16,op=w[0]&65535u;if(!n||n>total-at)goto done;at+=n;
        switch(op){
        case 17:if(n!=2||w[1]!=1||cap++)goto done;break; /* Shader */
        case 14:if(n!=3||w[1]||w[2]!=1||model++)goto done;break;
        case 15:if(n<6||entry||w[1]!=5||!ID(w[2])||w[3]!=0x6e69616du||w[4])goto done;entry=w[2];for(uint32_t i=5;i<n;++i){if(!ID(w[i])||ids[w[i]].interfaces++)goto done;}break;
        case 16:if(n!=6||!entry||w[1]!=entry||w[2]!=17||!w[3]||width||w[4]!=1||w[5]!=1)goto done;width=w[3];break;
        case 71:{if(n<3||!ID(w[1]))goto done;rv_spv_id *t=&ids[w[1]];uint32_t flag=0;switch(w[2]){case 2:flag=RV_SPV_BLOCK;break;case 24:flag=RV_SPV_NOWRITE;break;case 33:flag=RV_SPV_BIND;break;case 34:flag=RV_SPV_SET;break;case 6:flag=RV_SPV_STRIDE;break;case 11:flag=RV_SPV_BUILTIN;break;default:goto done;}if(t->flags&flag||n!=((flag&(RV_SPV_BLOCK|RV_SPV_NOWRITE))?3u:4u))goto done;t->flags|=flag;if(flag==RV_SPV_BIND)t->binding=w[3];if(flag==RV_SPV_SET)t->set=w[3];if(flag==RV_SPV_STRIDE)t->stride=w[3];if(flag==RV_SPV_BUILTIN)t->builtin=w[3];break;}
        case 72:{if(n!=5||!ID(w[1])||w[2]>=64||w[3]!=35)goto done;rv_spv_id *t=&ids[w[1]];uint32_t bit=1u<<(w[2]%32);if(t->offset_mask[w[2]/32]&bit)goto done;t->offset_mask[w[2]/32]|=bit;t->offsets[w[2]]=w[4];break;}
        case 21:case 22:case 23:case 28:case 30:case 32:case 43:case 59:{uint32_t index=(op==43||op==59)?2:1;if(n<=index||!ID(w[index])||ids[w[index]].op)goto done;ids[w[index]].op=op;ids[w[index]].n=n;ids[w[index]].type=w;break;}
        case 10:case 331:case 73:case 74:case 75:goto done; /* extension, LocalSizeId, decoration groups */
        default:break;
        }
    }
    if(!entry||cap!=1||model!=1||width!=p->workgroup_size)goto done;
    for(uint32_t i=1;i<bound;++i){rv_spv_id *v=&ids[i];if(v->op!=59){if(v->interfaces)goto done;continue;}const uint32_t *w=v->type;if(v->n!=4||!ID(w[1]))goto done;rv_spv_id *ptr=&ids[w[1]];if(ptr->op!=32||ptr->n!=4||ptr->type[2]!=w[3]||!ID(ptr->type[3]))goto done;rv_spv_id *t=&ids[ptr->type[3]];
        if(w[3]==7){if(v->interfaces||v->flags)goto done;continue;} /* function local */
        if(!v->interfaces)goto done;
        if(w[3]==1){if(gid++||v->flags!=RV_SPV_BUILTIN||v->builtin!=28||t->op!=23||t->n!=4||t->type[3]!=3||!ID(t->type[2]))goto done;rv_spv_id *u=&ids[t->type[2]];if(u->op!=21||u->n!=4||u->type[2]!=32||u->type[3])goto done;continue;}
        if(w[3]!=12||v->set||v->binding>=p->binding_count||(seen&(1u<<v->binding)))goto done;
        const rhi_resident_binding_t *b=&p->bindings[v->binding];uint32_t flags=RV_SPV_SET|RV_SPV_BIND|(b->access==RHI_STORAGE_READ?RV_SPV_NOWRITE:0);if(v->flags!=flags||t->op!=30||t->n!=3||t->flags!=RV_SPV_BLOCK||t->offset_mask[0]!=1||t->offset_mask[1]||t->offsets[0]||!ID(t->type[2]))goto done;
        rv_spv_id *a=&ids[t->type[2]];if(a->op!=28||a->n!=4||a->offset_mask[0]||a->offset_mask[1]||a->flags!=RV_SPV_STRIDE||a->stride!=b->stride||!ID(a->type[3]))goto done;rv_spv_id *c=&ids[a->type[3]];
        if(c->op!=43||c->n!=4||c->type[3]!=b->count||!ID(c->type[1]))goto done;rv_spv_id *u=&ids[c->type[1]];if(u->op!=21||u->n!=4||u->type[2]!=32||u->type[3]||!rv_spv_layout(ids,bound,a->type[2],b->stride))goto done;
        seen|=1u<<v->binding;
    }
    ok=gid==1&&seen==((1u<<p->binding_count)-1u);
done:free(ids);return ok;
#undef ID
}
#endif
