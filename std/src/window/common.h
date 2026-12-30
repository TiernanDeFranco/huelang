#ifndef HUE_WINDOW_COMMON_H
#define HUE_WINDOW_COMMON_H
#include <stdint.h>
#include <stddef.h>
#include <string.h>
enum {
    HUE_WINDOW_NONE=0, HUE_WINDOW_KEY_DOWN=1, HUE_WINDOW_RESIZED=2, HUE_WINDOW_CLOSED=3,
    HUE_WINDOW_KEY_UP=4, HUE_WINDOW_FOCUS_GAINED=5, HUE_WINDOW_FOCUS_LOST=6,
    HUE_WINDOW_MOUSE_MOVED=7, HUE_WINDOW_MOUSE_DOWN=8, HUE_WINDOW_MOUSE_UP=9,
    HUE_WINDOW_SCROLLED=10, HUE_WINDOW_TEXT=11, HUE_WINDOW_MOUSE_ENTERED=12,
    HUE_WINDOW_MOUSE_LEFT=13, HUE_WINDOW_INPUT_CANCELLED=14, HUE_WINDOW_CAPTURE_CANCELLED=15
};
enum { HUE_EVENT_REPEAT=1, HUE_EVENT_OVERFLOW=2 };
struct HueWindowEvent { uint32_t kind,key,width,height; };
struct HueInputEvent {
    uint32_t kind,key,width,height;
    int32_t x,y,scroll_x,scroll_y;
    uint32_t codepoint,flags;
};
struct HueMousePosition { int32_t x,y; };
struct HueWindowSize { uint32_t width,height; };
_Static_assert(sizeof(struct HueWindowEvent)==16,"legacy window ABI");
_Static_assert(sizeof(struct HueInputEvent)==40 && offsetof(struct HueInputEvent,x)==16 && offsetof(struct HueInputEvent,codepoint)==32,"input event ABI");
_Static_assert(sizeof(struct HueMousePosition)==8 && sizeof(struct HueWindowSize)==8,"window query ABI");
enum { HUE_EVENT_CAP=256, HUE_KEY_NUMPAD_ENTER=256, HUE_KEY_CAP=257 };
struct HueInputState {
    struct HueInputEvent queue[HUE_EVENT_CAP];
    unsigned head,tail;
    uint8_t keys[HUE_KEY_CAP],buttons[6];
    int32_t x,y;
    uint32_t width,height;
    uint8_t focused,inside,visible,destroyed,overflow;
};
static void hue_push(struct HueInputState *s,struct HueInputEvent e) {
    const unsigned previous=(s->tail+HUE_EVENT_CAP-1)%HUE_EVENT_CAP;
    // High frequency motion and resize may coalesce only with their immediately
    // preceding type; never reorder discrete key, button or focus events.
    if(s->head!=s->tail && (e.kind==HUE_WINDOW_MOUSE_MOVED||e.kind==HUE_WINDOW_RESIZED) && s->queue[previous].kind==e.kind){
        s->queue[previous]=e;return;
    }
    unsigned next=(s->tail+1)%HUE_EVENT_CAP;
    if(next==s->head){s->head=(s->head+1)%HUE_EVENT_CAP;s->overflow=1;}
    s->queue[s->tail]=e;s->tail=next;
}
static int hue_pop(struct HueInputState *s,struct HueInputEvent *out){
    if(s->head==s->tail)return 0;
    *out=s->queue[s->head];s->head=(s->head+1)%HUE_EVENT_CAP;
    if(s->overflow){out->flags|=HUE_EVENT_OVERFLOW;s->overflow=0;}
    return 1;
}
static void hue_simple(struct HueInputState *s,uint32_t kind){
    hue_push(s,(struct HueInputEvent){.kind=kind});
}
static void hue_key(struct HueInputState *s,uint32_t key,int pressed,int repeat){
    if(key>=HUE_KEY_CAP||(!pressed&&!s->keys[key]))return;
    s->keys[key]=(uint8_t)(pressed!=0);
    hue_push(s,(struct HueInputEvent){.kind=pressed?HUE_WINDOW_KEY_DOWN:HUE_WINDOW_KEY_UP,.key=key,.flags=repeat?HUE_EVENT_REPEAT:0});
}
static void hue_focus(struct HueInputState *s,int focused){
    s->focused=(uint8_t)(focused!=0);
    if(!focused){memset(s->keys,0,sizeof(s->keys));memset(s->buttons,0,sizeof(s->buttons));}
    hue_simple(s,focused?HUE_WINDOW_FOCUS_GAINED:HUE_WINDOW_FOCUS_LOST);
    if(!focused)hue_simple(s,HUE_WINDOW_INPUT_CANCELLED);
}
static void hue_capture_cancel(struct HueInputState *s){
    int held=0;for(unsigned i=1;i<6;i++)held|=s->buttons[i]!=0;
    memset(s->buttons,0,sizeof(s->buttons));
    if(held)hue_simple(s,HUE_WINDOW_CAPTURE_CANCELLED);
}
static void hue_move(struct HueInputState *s,int32_t x,int32_t y){
    s->x=x;s->y=y;hue_push(s,(struct HueInputEvent){.kind=HUE_WINDOW_MOUSE_MOVED,.x=x,.y=y});
}
static void hue_button(struct HueInputState *s,uint32_t key,int pressed,int32_t x,int32_t y){
    s->x=x;s->y=y;if(!pressed&&(key>=6||!s->buttons[key]))return;
    if(key<6)s->buttons[key]=(uint8_t)(pressed!=0);
    hue_push(s,(struct HueInputEvent){.kind=pressed?HUE_WINDOW_MOUSE_DOWN:HUE_WINDOW_MOUSE_UP,.key=key,.x=x,.y=y});
}
static void hue_scroll(struct HueInputState *s,int32_t dx,int32_t dy,int32_t x,int32_t y){
    s->x=x;s->y=y;hue_push(s,(struct HueInputEvent){.kind=HUE_WINDOW_SCROLLED,.x=x,.y=y,.scroll_x=dx,.scroll_y=dy});
}
static void hue_resize(struct HueInputState *s,uint32_t width,uint32_t height){
    s->width=width;s->height=height;hue_push(s,(struct HueInputEvent){.kind=HUE_WINDOW_RESIZED,.width=width,.height=height});
}
static void hue_text(struct HueInputState *s,uint32_t cp){
    if(cp<=0x10ffff && (cp<0xd800||cp>0xdfff) && cp!=0)
        hue_push(s,(struct HueInputEvent){.kind=HUE_WINDOW_TEXT,.codepoint=cp});
}
static void hue_destroyed(struct HueInputState *s){
    s->destroyed=1;s->visible=0;s->focused=0;s->inside=0;
    memset(s->keys,0,sizeof(s->keys));memset(s->buttons,0,sizeof(s->buttons));
    hue_simple(s,HUE_WINDOW_CLOSED);
}
#endif
