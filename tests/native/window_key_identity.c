#include <assert.h>
#include <stdio.h>
#include "../../std/src/window/native.c"
int main(void){
 assert(hue_win_key(VK_SHIFT,0x2a<<16)==VK_LSHIFT);
 assert(hue_win_key(VK_SHIFT,0x36<<16)==VK_RSHIFT);
 assert(hue_win_key(VK_CONTROL,0)==VK_LCONTROL);
 assert(hue_win_key(VK_CONTROL,1<<24)==VK_RCONTROL);
 assert(hue_win_key(VK_MENU,0)==VK_LMENU);
 assert(hue_win_key(VK_MENU,1<<24)==VK_RMENU);
 assert(hue_win_key(VK_RETURN,0)==VK_RETURN);
 assert(hue_win_key(VK_RETURN,1<<24)==HUE_KEY_NUMPAD_ENTER);
 struct HueWindow w={0};w.owner=GetCurrentThreadId();
 hue_key(&w.input,160,1,0);hue_key(&w.input,161,1,0);
 assert(hue_window_key_held(&w,16)&&hue_window_key_held(&w,160)&&hue_window_key_held(&w,161));
 hue_key(&w.input,160,0,0);assert(hue_window_key_held(&w,16));
 hue_key(&w.input,161,0,0);assert(!hue_window_key_held(&w,16));
 hue_key(&w.input,HUE_KEY_NUMPAD_ENTER,1,0);
 assert(hue_window_key_held(&w,256)&&!hue_window_key_held(&w,13));
 hue_key(&w.input,HUE_KEY_NUMPAD_ENTER,0,0);assert(!hue_window_key_held(&w,256));
 puts("PASS Window key identities, simultaneous modifier sides and independent keypad Enter");
}
