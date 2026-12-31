#import <Foundation/Foundation.h>
#define RHI_IMPLEMENTATION
#include "rhi_metal.h"
#include <stdio.h>
#include <string.h>
#define CHECK(x) do{if(!(x)){fprintf(stderr,"compute line %d: %s\n",__LINE__,#x);return 1;}}while(0)
static uint32_t oracle(uint32_t v,uint32_t i){uint32_t a=v*3u+i;return a^(a>>16);}
int main(int argc,const char**argv){@autoreleasepool{
    CHECK(argc==3||argc==4);
    NSData*lib=[NSData dataWithContentsOfFile:[NSString stringWithUTF8String:argv[1]]];
    CHECK(lib&&lib.length>=4&&lib.length<=16*1024*1024);
    size_t entry=strlen(argv[2])+1,ew=(entry+3)/4,lw=(lib.length+3)/4,count=5+ew+lw,bytes=count*4;
    uint32_t*words=calloc(count,4);CHECK(words);
    words[0]=UINT32_C(0x31434d48);words[1]=(uint32_t)lib.length;words[2]=(uint32_t)entry;words[3]=7;
    memcpy(words+5,argv[2],entry);memcpy(words+5+ew,lib.bytes,lib.length);
    rhi_device_desc_t desc={.backend=rhi_metal_backend(),.force_bindful_fallback=argc==4};
    rhi_t*r=NULL;CHECK(rhi_init(&desc,&r)==RHI_OK);
    rhi_capabilities_t caps;CHECK(rhi_capabilities(r,&caps)==RHI_OK&&caps.compute&&caps.max_workgroup_size>=7&&caps.max_workgroups==65535);
    uint32_t kernel=123,other=123;
    CHECK(rhi_create_compute(r,words,bytes-4,7,57,&other)==RHI_ERROR_INVALID_ARGUMENT&&!other);
    CHECK(rhi_create_compute(r,words,bytes,8,57,&other)==RHI_ERROR_INVALID_ARGUMENT&&!other);
    words[0]^=1;CHECK(rhi_create_compute(r,words,bytes,7,57,&other)==RHI_ERROR_INVALID_ARGUMENT&&!other);words[0]^=1;
    words[4]=1;CHECK(rhi_create_compute(r,words,bytes,7,57,&other)==RHI_ERROR_INVALID_ARGUMENT&&!other);words[4]=0;
    char*name=(char*)(words+5);char first=name[0];name[0]='/';
    CHECK(rhi_create_compute(r,words,bytes,7,57,&other)==RHI_ERROR_INVALID_ARGUMENT&&!other);
    name[0]='x';CHECK(rhi_create_compute(r,words,bytes,7,57,&other)==RHI_ERROR_INVALID_ARGUMENT&&!other);name[0]=first;
    CHECK(rhi_create_compute(r,words,bytes,7,65535*7+1,&other)==RHI_ERROR_UNSUPPORTED&&!other);
    CHECK(rhi_create_compute(r,words,bytes,7,57,&kernel)==RHI_OK&&kernel);
    rhi_t*foreign=NULL;uint32_t foreign_kernel=0;
    CHECK(rhi_init(&desc,&foreign)==RHI_OK);
    CHECK(rhi_create_compute(foreign,words,bytes,7,57,&foreign_kernel)==RHI_OK&&foreign_kernel!=kernel);
    CHECK((foreign_kernel&RHI_HANDLE_SLOT_MASK)==(kernel&RHI_HANDLE_SLOT_MASK));
    CHECK(rhi_destroy_compute(r,foreign_kernel)==RHI_ERROR_INVALID_HANDLE);
    uint32_t input[58],output[58];
    for(uint32_t i=0;i<58;++i){input[i]=i*UINT32_C(2654435761)+UINT32_MAX;output[i]=0xdeadbeef;}
    CHECK(rhi_run_compute(r,foreign_kernel,input,output,1)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_run_compute(foreign,kernel,input,output,1)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_destroy_compute(foreign,foreign_kernel)==RHI_OK);
    rhi_shutdown(foreign);
    CHECK(rhi_run_compute(r,kernel,input,output,58)==RHI_ERROR_LIMIT);
    for(uint32_t i=0;i<58;++i)CHECK(output[i]==0xdeadbeef);
    CHECK(rhi_run_compute(r,kernel,NULL,NULL,0)==RHI_OK);
    CHECK(rhi_begin_frame(r)==RHI_OK);
    CHECK(rhi_run_compute(r,kernel,input,output,57)==RHI_ERROR_INVALID_STATE);
    CHECK(rhi_create_compute(r,words,bytes,7,57,&other)==RHI_ERROR_INVALID_STATE&&!other);
    CHECK(rhi_destroy_compute(r,kernel)==RHI_ERROR_INVALID_STATE);
    CHECK(rhi_end_frame(r)==RHI_OK);
    const uint32_t runs[]={57,1,8,56,7,57};
    unsigned terms=0;
    for(unsigned pass=0;pass<sizeof(runs)/sizeof(runs[0]);++pass){
        for(uint32_t i=0;i<58;++i){input[i]^=UINT32_C(987654321)+pass;output[i]=0xdeadbeef;}
        CHECK(rhi_run_compute(r,kernel,input,output,runs[pass])==RHI_OK);
        for(uint32_t i=0;i<runs[pass];++i)CHECK(output[i]==oracle(input[i],i));
        for(uint32_t i=runs[pass];i<58;++i)CHECK(output[i]==0xdeadbeef);
        terms+=runs[pass];
    }
    // Input and output are copied separately; native dispatch supports alias
    // safely even though the generic generated CPU helper requires disjoint.
    uint32_t expected[57];for(uint32_t i=0;i<57;++i)expected[i]=oracle(input[i],i);
    CHECK(rhi_run_compute(r,kernel,input,input,57)==RHI_OK);
    CHECK(!memcmp(input,expected,sizeof(expected)));terms+=57;
    CHECK(rhi_destroy_compute(r,kernel)==RHI_OK);
    CHECK(rhi_run_compute(r,kernel,input,output,57)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_destroy_compute(r,kernel)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_create_compute(r,words,bytes,7,57,&other)==RHI_OK&&other!=kernel);
    uint32_t zero=0;rhi_buffer_desc_t bd={sizeof(zero),&zero};rhi_buffer_t buffer=0;
    CHECK(rhi_create_buffer(r,&bd,&buffer)==RHI_OK);
    CHECK(rhi_run_compute(r,buffer,input,output,1)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_destroy_buffer(r,other)==RHI_ERROR_INVALID_HANDLE);
    CHECK(rhi_destroy_buffer(r,buffer)==RHI_OK);
    CHECK(rhi_destroy_compute(r,other)==RHI_OK);
    rhi_shutdown(r);free(words);
    printf("PASS native compute %u exact u32 outputs, width 7, direct=%u\n",terms,argc==4);return 0;
}}
