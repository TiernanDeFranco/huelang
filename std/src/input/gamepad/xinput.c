/* System XInput provider. No allocations or module lookup during polling. */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <xinput.h>
#include <stdint.h>
#include <stddef.h>
#include <stdlib.h>
#include <string.h>

struct HueGamepadState {
    uint32_t packet;
    uint16_t buttons;
    int16_t left_x,left_y,right_x,right_y;
    uint8_t left_trigger,right_trigger;
};
_Static_assert(sizeof(struct HueGamepadState)==16,"gamepad state ABI size");
_Static_assert(offsetof(struct HueGamepadState,left_x)==6,"gamepad state ABI stick offset");
_Static_assert(offsetof(struct HueGamepadState,left_trigger)==14,"gamepad state ABI trigger offset");

typedef DWORD (WINAPI *HueXInputGet)(DWORD,XINPUT_STATE*);
typedef DWORD (WINAPI *HueXInputSet)(DWORD,XINPUT_VIBRATION*);
struct HueGamepadProvider { HMODULE module; HueXInputGet get; HueXInputSet set; uint8_t vibrating; };
_Static_assert(sizeof(HueXInputGet)==sizeof(FARPROC),"Win32 function-pointer representation");
_Static_assert(sizeof(HueXInputSet)==sizeof(FARPROC),"Win32 function-pointer representation");

static int32_t hue_gamepad_status(DWORD result){
    if(result==ERROR_SUCCESS)return 0;
    if(result==ERROR_DEVICE_NOT_CONNECTED)return 1;
    return 3;
}
static void hue_gamepad_copy(struct HueGamepadState *out,const XINPUT_STATE *state){
    out->packet=state->dwPacketNumber;
    /* Keep the raw bitfield; the portable Button enum exposes only documented bits. */
    out->buttons=state->Gamepad.wButtons;
    out->left_x=state->Gamepad.sThumbLX;out->left_y=state->Gamepad.sThumbLY;
    out->right_x=state->Gamepad.sThumbRX;out->right_y=state->Gamepad.sThumbRY;
    out->left_trigger=state->Gamepad.bLeftTrigger;out->right_trigger=state->Gamepad.bRightTrigger;
}
void *hue_gamepad_open(int32_t *status){
    if(!status)return NULL;
    *status=3;
    /* Absolute system search only: no working-directory DLL loading. */
    static const wchar_t *const names[]={L"xinput1_4.dll",L"xinput9_1_0.dll"};
    for(size_t i=0;i<sizeof names/sizeof names[0];++i){
        HMODULE module=LoadLibraryExW(names[i],NULL,LOAD_LIBRARY_SEARCH_SYSTEM32);
        if(!module)continue;
        FARPROC get=GetProcAddress(module,"XInputGetState");
        FARPROC set=GetProcAddress(module,"XInputSetState");
        if(!get||!set){FreeLibrary(module);continue;}
        struct HueGamepadProvider *p=calloc(1,sizeof *p);
        if(!p){FreeLibrary(module);*status=4;return NULL;}
        p->module=module;
        memcpy(&p->get,&get,sizeof get);memcpy(&p->set,&set,sizeof set);
        *status=0;return p;
    }
    return NULL;
}
int32_t hue_gamepad_poll(void *provider,uint32_t slot,struct HueGamepadState *out){
    if(!out)return 3;
    memset(out,0,sizeof *out);
    if(slot>=4)return 2;
    struct HueGamepadProvider *p=provider;
    if(!p||!p->get)return 3;
    XINPUT_STATE snapshot;memset(&snapshot,0,sizeof snapshot);
    DWORD result=p->get(slot,&snapshot);
    if(result!=ERROR_SUCCESS){
        if(result==ERROR_DEVICE_NOT_CONNECTED)p->vibrating&=(uint8_t)~(1u<<slot);
        return hue_gamepad_status(result);
    }
    hue_gamepad_copy(out,&snapshot);
    return 0;
}
int32_t hue_gamepad_vibrate(void *provider,uint32_t slot,uint16_t left,uint16_t right){
    if(slot>=4)return 2;
    struct HueGamepadProvider *p=provider;
    if(!p||!p->set)return 3;
    XINPUT_VIBRATION vibration;vibration.wLeftMotorSpeed=left;vibration.wRightMotorSpeed=right;
    DWORD result=p->set(slot,&vibration);
    if(result==ERROR_SUCCESS){
        uint8_t mask=(uint8_t)(1u<<slot);
        if(left||right)p->vibrating|=mask;else p->vibrating&=(uint8_t)~mask;
    }else if(result==ERROR_DEVICE_NOT_CONNECTED)p->vibrating&=(uint8_t)~(1u<<slot);
    return hue_gamepad_status(result);
}
int32_t hue_gamepad_stop(void *provider){
    struct HueGamepadProvider *p=provider;
    if(!p||!p->set)return 3;
    int32_t status=0;
    XINPUT_VIBRATION zero={0,0};
    for(DWORD slot=0;slot<4;++slot)if(p->vibrating & (1u<<slot)){
        DWORD result=p->set(slot,&zero);
        if(result==ERROR_SUCCESS||result==ERROR_DEVICE_NOT_CONNECTED)p->vibrating&=(uint8_t)~(1u<<slot);
        else status=3; /* Retain ownership so an explicit retry can stop it. */
    }
    return status;
}
void hue_gamepad_close(void *provider){
    struct HueGamepadProvider *p=provider;
    if(!p)return;
    (void)hue_gamepad_stop(p);
    HMODULE module=p->module;
    free(p);
    if(module)FreeLibrary(module);
}
