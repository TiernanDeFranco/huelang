#include "pcm_apple.h"
#include <AudioToolbox/AudioQueue.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdlib.h>
#include <string.h>

enum { HUE_PCM_INVALID=-1,HUE_PCM_ALLOC=-2,HUE_PCM_STATE=-3,HUE_PCM_BLOCKS=3 };
struct HuePcmOutput {
    AudioQueueRef queue;
    pthread_mutex_t gate;
    HuePcmFill fill;
    void *context;
    uint32_t frames,bytes;
    _Atomic bool closing;
    _Atomic int32_t status;
};
int32_t hue_pcm_output_provider(void){return 1;}
static AudioStreamBasicDescription pcm_format(uint32_t rate,uint32_t channels){
    AudioStreamBasicDescription f={0};
    f.mSampleRate=rate;f.mFormatID=kAudioFormatLinearPCM;
    f.mFormatFlags=kAudioFormatFlagIsFloat|kAudioFormatFlagIsPacked|kAudioFormatFlagsNativeEndian;
    f.mBytesPerPacket=f.mBytesPerFrame=channels*sizeof(float);
    f.mFramesPerPacket=1;f.mChannelsPerFrame=channels;f.mBitsPerChannel=32;
    return f;
}
static OSStatus pcm_fill(HuePcmOutput*out,AudioQueueBufferRef b){
    if(!b||b->mAudioDataBytesCapacity<out->bytes)return HUE_PCM_STATE;
    pthread_mutex_lock(&out->gate);
    if(atomic_load_explicit(&out->closing,memory_order_acquire)||!out->fill){
        pthread_mutex_unlock(&out->gate);return HUE_PCM_STATE;
    }
    memset(b->mAudioData,0,out->bytes);
    out->fill(out->context,b->mAudioData,out->frames);
    b->mAudioDataByteSize=out->bytes;
    pthread_mutex_unlock(&out->gate);
    return noErr;
}
static void pcm_callback(void*context,AudioQueueRef queue,AudioQueueBufferRef b){
    HuePcmOutput*out=context;
    if(atomic_load_explicit(&out->closing,memory_order_acquire))return;
    OSStatus status=pcm_fill(out,b);
    if(!status&&!atomic_load_explicit(&out->closing,memory_order_acquire))
        status=AudioQueueEnqueueBuffer(queue,b,0,NULL);
    if(status&&!atomic_load_explicit(&out->closing,memory_order_acquire))
        atomic_store_explicit(&out->status,status,memory_order_release);
}
int32_t hue_pcm_output_close(HuePcmOutput*out){
    if(!out)return 0;
    atomic_store_explicit(&out->closing,true,memory_order_release);
    /* Wait only for a current fill, never hold this gate across native stop or
       disposal. If the OS refuses disposal, the detached native callback box
       survives; no late callback can access the caller's released context. */
    pthread_mutex_lock(&out->gate);out->fill=NULL;out->context=NULL;
    pthread_mutex_unlock(&out->gate);
    OSStatus status=noErr;
    if(out->queue){
        (void)AudioQueueStop(out->queue,true);
        status=AudioQueueDispose(out->queue,true);
    }
    if(!status){pthread_mutex_destroy(&out->gate);free(out);}
    return status;
}
static HuePcmOutput *pcm_open(uint32_t rate,uint32_t channels,uint32_t frames,
                HuePcmFill fill,void*context,int32_t*status,bool offline){
    if(status)*status=HUE_PCM_INVALID;
    if(rate<8000||rate>192000||(channels!=1&&channels!=2)||frames<64||frames>4096||!fill)return NULL;
    HuePcmOutput*out=calloc(1,sizeof *out);
    if(!out){if(status)*status=HUE_PCM_ALLOC;return NULL;}
    if(pthread_mutex_init(&out->gate,NULL)){
        free(out);if(status)*status=HUE_PCM_ALLOC;return NULL;
    }
    out->fill=fill;out->context=context;out->frames=frames;
    out->bytes=frames*channels*sizeof(float);
    atomic_init(&out->closing,false);atomic_init(&out->status,0);
    AudioStreamBasicDescription f=pcm_format(rate,channels);
    OSStatus error=AudioQueueNewOutput(&f,pcm_callback,out,NULL,NULL,0,&out->queue);
    /* Only private native test uses offline mode, set before starting. */
    if(!error&&offline)error=AudioQueueSetOfflineRenderFormat(out->queue,&f,NULL);
    for(unsigned i=0;!error&&i<HUE_PCM_BLOCKS;i++){
        AudioQueueBufferRef b=NULL;
        error=AudioQueueAllocateBuffer(out->queue,out->bytes,&b);
        if(!error)error=pcm_fill(out,b);
        if(!error)error=AudioQueueEnqueueBuffer(out->queue,b,0,NULL);
    }
    if(!error)error=AudioQueueStart(out->queue,NULL);
    if(error){(void)hue_pcm_output_close(out);out=NULL;}
    if(status)*status=error;
    return out;
}
HuePcmOutput *hue_pcm_output_open(uint32_t rate,uint32_t channels,uint32_t frames,
                                 HuePcmFill fill,void*context,int32_t*status){
    return pcm_open(rate,channels,frames,fill,context,status,false);
}
int32_t hue_pcm_output_status(const HuePcmOutput*out){
    return out?atomic_load_explicit(&out->status,memory_order_acquire):HUE_PCM_INVALID;
}
