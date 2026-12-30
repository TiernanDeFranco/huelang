#ifndef HUE_WINDOW_QUERIES_H
#define HUE_WINDOW_QUERIES_H
/* Shared state queries, legacy event conversion, and no platform-dependent
 * key state or focus assumptions. The provider owns event pumping. */
uint8_t hue_window_key_held(void *opaque,uint32_t key){
    HUE_WINDOW_TYPE *w=opaque;if(!HUE_WINDOW_OWNS(w)||key>=HUE_KEY_CAP)return 0;
    if(key==16)return w->input.keys[16]||w->input.keys[160]||w->input.keys[161];
    if(key==17)return w->input.keys[17]||w->input.keys[162]||w->input.keys[163];
    if(key==18)return w->input.keys[18]||w->input.keys[164]||w->input.keys[165];
    return w->input.keys[key];
}
uint8_t hue_window_mouse_held(void *opaque,uint32_t button){
    HUE_WINDOW_TYPE *w=opaque;return HUE_WINDOW_OWNS(w)&&button<6?w->input.buttons[button]:0;
}
uint8_t hue_window_focused(void *opaque){
    HUE_WINDOW_TYPE *w=opaque;return HUE_WINDOW_OWNS(w)?w->input.focused:0;
}
uint8_t hue_window_visible(void *opaque){
    HUE_WINDOW_TYPE *w=opaque;return HUE_WINDOW_OWNS(w)?w->input.visible:0;
}
uint8_t hue_window_mouse_position(void *opaque,struct HueMousePosition *out){
    HUE_WINDOW_TYPE *w=opaque;if(!HUE_WINDOW_OWNS(w)||!out)return 0;
    out->x=w->input.x;out->y=w->input.y;return 1;
}
uint8_t hue_window_client_size(void *opaque,struct HueWindowSize *out){
    HUE_WINDOW_TYPE *w=opaque;if(!HUE_WINDOW_OWNS(w)||!out)return 0;
    out->width=w->input.width;out->height=w->input.height;return 1;
}
static uint8_t hue_legacy(void *opaque,struct HueWindowEvent *out,int wait){
    struct HueInputEvent event;if(!out)return 0;
    while(wait?hue_window_wait_input(opaque,&event):hue_window_poll_input(opaque,&event)){
        if(event.kind==HUE_WINDOW_KEY_DOWN||event.kind==HUE_WINDOW_RESIZED||event.kind==HUE_WINDOW_CLOSED){
            uint32_t key=event.key;
            if(event.kind==HUE_WINDOW_KEY_DOWN){
                if(key==160||key==161)key=16;
                else if(key==162||key==163)key=17;
                else if(key==164||key==165)key=18;
                else if(key==HUE_KEY_NUMPAD_ENTER)key=13;
            }
            *out=(struct HueWindowEvent){event.kind,key,event.width,event.height};return 1;
        }
    }
    return 0;
}
uint8_t hue_window_poll(void *opaque,struct HueWindowEvent *out){return hue_legacy(opaque,out,0);}
uint8_t hue_window_wait_event(void *opaque,struct HueWindowEvent *out){return hue_legacy(opaque,out,1);}
#endif
