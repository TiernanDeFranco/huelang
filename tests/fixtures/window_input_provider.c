/* Real Win32 window with targeted synthetic input; no global mouse/keyboard. */
#include "../../std/src/window/native.c"
#include <stdio.h>
#define CHECK(x) do{if(!(x)){fprintf(stderr,"line %d: %s\n",__LINE__,#x);return 1;}}while(0)
static void drain(void*w){struct HueInputEvent e;while(hue_window_poll_input(w,&e)){}}
static int event(void*w,uint32_t kind,struct HueInputEvent *e){for(int i=0;i<512;i++){if(!hue_window_poll_input(w,e))return 0;if(e->kind==kind)return 1;}return 0;}
int main(void){
    int32_t status=-1;void*w=hue_window_create("Hue Input Test",320,200,&status);
    CHECK(w&&status==0);drain(w);
    HWND h=(HWND)(uintptr_t)hue_window_native_window(w);CHECK(h!=NULL);
    struct HueWindowSize size={0};CHECK(hue_window_client_size(w,&size)&&size.width==320&&size.height==200);
    CHECK(hue_window_set_size(w,400,250));drain(w);
    CHECK(hue_window_client_size(w,&size)&&size.width==400&&size.height==250);
    CHECK(hue_window_set_title(w,"Hue \xe2\x98\x83"));
    wchar_t title[64];CHECK(GetWindowTextW(h,title,64)>0&&title[4]==0x2603);
    struct HueInputEvent e;
    CHECK(PostMessageW(h,WM_SETFOCUS,0,0));CHECK(event(w,HUE_WINDOW_FOCUS_GAINED,&e)&&hue_window_focused(w));
    CHECK(PostMessageW(h,WM_KEYDOWN,'A',0));CHECK(event(w,HUE_WINDOW_KEY_DOWN,&e)&&e.key=='A'&&hue_window_key_held(w,'A'));
    CHECK(PostMessageW(h,WM_KEYDOWN,'A',1L<<30));CHECK(event(w,HUE_WINDOW_KEY_DOWN,&e)&&(e.flags&HUE_EVENT_REPEAT));
    CHECK(PostMessageW(h,WM_KEYUP,'A',0));CHECK(event(w,HUE_WINDOW_KEY_UP,&e)&&!hue_window_key_held(w,'A'));
    CHECK(PostMessageW(h,WM_MOUSEMOVE,0,MAKELPARAM(12,34)));CHECK(event(w,HUE_WINDOW_MOUSE_MOVED,&e)&&e.x==12&&e.y==34);
    struct HueMousePosition pos;CHECK(hue_window_mouse_position(w,&pos)&&pos.x==12&&pos.y==34);
    CHECK(PostMessageW(h,WM_LBUTTONDOWN,MK_LBUTTON,MAKELPARAM(12,34)));CHECK(event(w,HUE_WINDOW_MOUSE_DOWN,&e)&&e.key==1&&hue_window_mouse_held(w,1));
    CHECK(PostMessageW(h,WM_LBUTTONUP,0,MAKELPARAM(12,34)));CHECK(event(w,HUE_WINDOW_MOUSE_UP,&e)&&e.key==1&&!hue_window_mouse_held(w,1));
    /* A cancelled drag must not produce a normal release, even if a
       delayed native mouse-up arrives at the former capture owner. */
    void *other=hue_window_create("Hue Input Test B",200,120,&status);
    CHECK(other&&status==0);drain(other);drain(w);
    HWND b=(HWND)(uintptr_t)hue_window_native_window(other);
    CHECK(PostMessageW(h,WM_LBUTTONDOWN,MK_LBUTTON,MAKELPARAM(10,20)));
    CHECK(event(w,HUE_WINDOW_MOUSE_DOWN,&e)&&hue_window_mouse_held(w,1));
    CHECK(PostMessageW(h,WM_CAPTURECHANGED,0,(LPARAM)b));
    CHECK(event(w,HUE_WINDOW_CAPTURE_CANCELLED,&e)&&!hue_window_mouse_held(w,1));
    CHECK(PostMessageW(h,WM_LBUTTONUP,0,MAKELPARAM(10,20)));
    CHECK(!event(w,HUE_WINDOW_MOUSE_UP,&e)&&!hue_window_mouse_held(other,1));
    CHECK(PostMessageW(h,WM_LBUTTONDOWN,MK_LBUTTON,MAKELPARAM(10,20)));
    CHECK(event(w,HUE_WINDOW_MOUSE_DOWN,&e)&&hue_window_mouse_held(w,1));
    CHECK(PostMessageW(h,WM_LBUTTONUP,0,MAKELPARAM(-10,-20)));
    CHECK(event(w,HUE_WINDOW_MOUSE_UP,&e)&&e.x==-10&&e.y==-20);
    CHECK(!event(w,HUE_WINDOW_MOUSE_UP,&e));
    hue_window_close(other);drain(w);
    CHECK(PostMessageW(h,WM_CHAR,0xd83d,0));CHECK(PostMessageW(h,WM_CHAR,0xde00,0));CHECK(event(w,HUE_WINDOW_TEXT,&e)&&e.codepoint==0x1f600);
    CHECK(PostMessageW(h,WM_KEYDOWN,'B',0));CHECK(event(w,HUE_WINDOW_KEY_DOWN,&e)&&hue_window_key_held(w,'B'));
    CHECK(PostMessageW(h,WM_KILLFOCUS,0,0));CHECK(event(w,HUE_WINDOW_FOCUS_LOST,&e)&&!hue_window_key_held(w,'B')&&!hue_window_focused(w));
    CHECK(event(w,HUE_WINDOW_INPUT_CANCELLED,&e));
    CHECK(hue_window_set_visible(w,0)&&!hue_window_visible(w));
    CHECK(hue_window_set_visible(w,1)&&hue_window_visible(w));drain(w);
    CHECK(hue_window_request_close(w));CHECK(event(w,HUE_WINDOW_CLOSED,&e)&&!hue_window_native_window(w));
    hue_window_close(w);puts("Win32 window + input oracle passed");return 0;
}
