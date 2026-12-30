#include <assert.h>
#include <stdio.h>
#include "../../std/src/input/gamepad/xinput.c"
static unsigned reads,writes;static DWORD result=ERROR_SUCCESS;static XINPUT_VIBRATION saved;
static DWORD WINAPI fake_get(DWORD slot,XINPUT_STATE *state){
    assert(slot<4);++reads;state->dwPacketNumber=0xFEDCBA98u;
    state->Gamepad.wButtons=0xffff;state->Gamepad.sThumbLX=INT16_MIN;
    state->Gamepad.sThumbLY=INT16_MAX;state->Gamepad.sThumbRX=-1234;
    state->Gamepad.sThumbRY=2345;state->Gamepad.bLeftTrigger=0;state->Gamepad.bRightTrigger=255;
    return result;
}
static DWORD WINAPI fake_set(DWORD slot,XINPUT_VIBRATION *state){assert(slot<4);++writes;saved=*state;return result;}
static int neutral(const struct HueGamepadState *p){struct HueGamepadState z={0};return memcmp(p,&z,sizeof z)==0;}
int main(void){
    struct HueGamepadProvider fake={.get=fake_get,.set=fake_set};struct HueGamepadState s;
    for(unsigned slot=0;slot<4;slot++){
        assert(hue_gamepad_poll(&fake,slot,&s)==0);
        assert(s.packet==0xFEDCBA98u&&s.buttons==0xFFFFu&&s.left_x==INT16_MIN&&s.left_y==INT16_MAX);
        assert(s.right_x==-1234&&s.right_y==2345&&s.left_trigger==0&&s.right_trigger==255);
    }
    assert(reads==4);assert(hue_gamepad_poll(&fake,4,&s)==2&&neutral(&s)&&reads==4);
    result=ERROR_DEVICE_NOT_CONNECTED;memset(&s,0xff,sizeof s);
    assert(hue_gamepad_poll(&fake,0,&s)==1&&neutral(&s)&&reads==5);
    result=ERROR_ACCESS_DENIED;assert(hue_gamepad_poll(&fake,0,&s)==3&&neutral(&s));
    assert(hue_gamepad_poll(NULL,0,&s)==3&&neutral(&s));
    result=ERROR_SUCCESS;assert(hue_gamepad_vibrate(&fake,1,65535,17)==0&&writes==1);
    assert(saved.wLeftMotorSpeed==65535&&saved.wRightMotorSpeed==17);
    assert(hue_gamepad_vibrate(&fake,4,1,1)==2&&writes==1);
    result=ERROR_DEVICE_NOT_CONNECTED;assert(hue_gamepad_vibrate(&fake,0,0,0)==1);
    result=ERROR_ACCESS_DENIED;assert(hue_gamepad_vibrate(&fake,0,0,0)==3);
    result=ERROR_SUCCESS;assert(hue_gamepad_vibrate(&fake,2,10,20)==0);unsigned before=writes;result=ERROR_DEVICE_NOT_CONNECTED;assert(hue_gamepad_poll(&fake,2,&s)==1);assert((fake.vibrating&4)==0);result=ERROR_ACCESS_DENIED;assert(hue_gamepad_stop(&fake)==3&&fake.vibrating==2&&writes==before+1);result=ERROR_SUCCESS;assert(hue_gamepad_stop(&fake)==0&&fake.vibrating==0&&writes==before+2);assert(saved.wLeftMotorSpeed==0&&saved.wRightMotorSpeed==0);assert(hue_gamepad_stop(&fake)==0&&writes==before+2);
    int32_t status=-1;void *provider=hue_gamepad_open(&status);
    assert(provider&&status==0);
    for(unsigned slot=0;slot<4;slot++){
        status=hue_gamepad_poll(provider,slot,&s);
        assert(status==0||status==1||status==3);if(status)assert(neutral(&s));
        printf("actual slot %u status %d\n",slot,status);
    }
    hue_gamepad_close(provider);puts("PASS XInput native provider and exact fake oracle");return 0;
}

