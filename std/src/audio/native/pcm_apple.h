#ifndef HUE_PCM_APPLE_H
#define HUE_PCM_APPLE_H
#include <stdint.h>
/* Internal hosted output-provider ABI for native clients. The owner thread
 * opens/closes; fill runs on an AudioQueue thread with a borrowed interleaved
 * f32 span (frames*channels). Fill must not retain it or reenter close; caller
 * synchronizes own state. No device is opened by the anchor. */
typedef struct HuePcmOutput HuePcmOutput;
typedef void (*HuePcmFill)(void *context, float *samples, uint32_t frames);
int32_t hue_pcm_output_provider(void);
HuePcmOutput *hue_pcm_output_open(uint32_t rate,uint32_t channels,uint32_t frames,
                                 HuePcmFill fill,void *context,int32_t *status);
int32_t hue_pcm_output_status(const HuePcmOutput *output);
int32_t hue_pcm_output_close(HuePcmOutput *output);
#endif
