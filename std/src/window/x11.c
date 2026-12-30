/* X11 hosted provider. Each window owns its Display connection and queue. */
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <X11/Xatom.h>
#include <X11/keysym.h>
#include <X11/XKBlib.h>
#include <pthread.h>
#include <stdlib.h>
#include <limits.h>
#include "common.h"
struct HueWindow { Display *display; Window window; Atom wm_protocols,wm_delete; XIM im; XIC ic; pthread_t owner; struct HueInputState input; };
static int owns(const struct HueWindow *w){return w&&pthread_equal(w->owner,pthread_self());}
static int live(const struct HueWindow *w){return owns(w)&&w->window&&!w->input.destroyed;}
static uint32_t portable_key(KeySym k){
    if(k>=XK_a&&k<=XK_z)return (uint32_t)(k-XK_a+'A');
    if(k>=XK_A&&k<=XK_Z)return (uint32_t)k;
    if(k>=XK_0&&k<=XK_9)return (uint32_t)k;
    if(k>=XK_F1&&k<=XK_F24)return 112u+(uint32_t)(k-XK_F1);
    if(k>=XK_KP_0&&k<=XK_KP_9)return 96u+(uint32_t)(k-XK_KP_0);
    switch(k){
    case XK_BackSpace:return 8;case XK_Tab:return 9;case XK_Return:return 13;case XK_KP_Enter:return HUE_KEY_NUMPAD_ENTER;
    case XK_Shift_L:return 160;case XK_Shift_R:return 161;case XK_Control_L:return 162;case XK_Control_R:return 163;
    case XK_Alt_L:return 164;case XK_Alt_R:return 165;case XK_Escape:return 27;case XK_space:return 32;
    case XK_Page_Up:return 33;case XK_Page_Down:return 34;case XK_End:return 35;case XK_Home:return 36;
    case XK_Left:return 37;case XK_Up:return 38;case XK_Right:return 39;case XK_Down:return 40;
    case XK_Insert:return 45;case XK_Delete:return 46;case XK_Super_L:return 91;case XK_Super_R:return 92;
    case XK_semicolon:return 186;case XK_equal:return 187;case XK_comma:return 188;case XK_minus:return 189;
    case XK_period:return 190;case XK_slash:return 191;case XK_grave:return 192;case XK_bracketleft:return 219;
    case XK_backslash:return 220;case XK_bracketright:return 221;case XK_apostrophe:return 222;
    default:return 0;
    }
}
static void decode_utf8(struct HueInputState *s,const char *text,int len){
    for(int i=0;i<len;){
        unsigned char b=(unsigned char)text[i++];uint32_t cp=b;int n=0;uint32_t minimum=0;
        if(b<0x80){hue_text(s,cp);continue;}
        if((b&0xe0)==0xc0){cp=b&31;n=1;minimum=0x80;}
        else if((b&0xf0)==0xe0){cp=b&15;n=2;minimum=0x800;}
        else if((b&0xf8)==0xf0){cp=b&7;n=3;minimum=0x10000;}else continue;
        if(n>len-i)break;int valid=1;
        for(int j=0;j<n;j++){unsigned char c=(unsigned char)text[i+j];if((c&0xc0)!=0x80){valid=0;break;}cp=(cp<<6)|(c&63);}
        if(valid){i+=n;if(cp>=minimum)hue_text(s,cp);}
    }
}
static uint32_t native_button(unsigned b){switch(b){case 1:return 1;case 2:return 3;case 3:return 2;case 8:return 4;case 9:return 5;default:return 0;}}
static void destroy_native(struct HueWindow *w){
    if(w->ic){XDestroyIC(w->ic);w->ic=NULL;}
    if(w->window){XDestroyWindow(w->display,w->window);w->window=0;XFlush(w->display);}
    if(!w->input.destroyed)hue_destroyed(&w->input);
}
static void dispatch(struct HueWindow *w,XEvent *e){
    struct HueInputState *s=&w->input;
    if(e->xany.window!=w->window)return;
    switch(e->type){
    case KeyPress:{
        uint32_t key=portable_key(XLookupKeysym(&e->xkey,0));
        int repeated=key<HUE_KEY_CAP&&key!=0&&s->keys[key];if(key)hue_key(s,key,1,repeated);
        if(XFilterEvent(e,w->window))break;
        char text[256];KeySym sym;Status status;
        if(w->ic){int n=Xutf8LookupString(w->ic,&e->xkey,text,sizeof(text),&sym,&status);
            if(n>0&&n<=(int)sizeof(text)&&(status==XLookupChars||status==XLookupBoth))decode_utf8(s,text,n);}
        else{int n=XLookupString(&e->xkey,text,sizeof(text),&sym,NULL);for(int i=0;i<n;i++)hue_text(s,(unsigned char)text[i]);}
        break;
    }
    case KeyRelease:{
        /* Non-XKB servers emulate repetition as a release/press pair. */
        if(XPending(w->display)){XEvent next;XPeekEvent(w->display,&next);
            if(next.type==KeyPress&&next.xkey.window==e->xkey.window&&next.xkey.keycode==e->xkey.keycode&&next.xkey.time==e->xkey.time)break;}
        uint32_t key=portable_key(XLookupKeysym(&e->xkey,0));if(key)hue_key(s,key,0,0);break;
    }
    case FocusIn:if(w->ic)XSetICFocus(w->ic);hue_focus(s,1);break;
    case FocusOut:if(w->ic)XUnsetICFocus(w->ic);hue_focus(s,0);break;
    case MotionNotify:hue_move(s,e->xmotion.x,e->xmotion.y);break;
    case EnterNotify:s->inside=1;hue_simple(s,HUE_WINDOW_MOUSE_ENTERED);break;
    case LeaveNotify:s->inside=0;hue_simple(s,HUE_WINDOW_MOUSE_LEFT);break;
    case ButtonPress:case ButtonRelease:{
        unsigned b=e->xbutton.button;int pressed=e->type==ButtonPress;
        if(b>=4&&b<=7){if(pressed)hue_scroll(s,b==6?-120:b==7?120:0,b==4?120:b==5?-120:0,e->xbutton.x,e->xbutton.y);break;}
        uint32_t key=native_button(b);if(key)hue_button(s,key,pressed,e->xbutton.x,e->xbutton.y);break;
    }
    case ConfigureNotify:if(s->width!=(uint32_t)e->xconfigure.width||s->height!=(uint32_t)e->xconfigure.height)hue_resize(s,(uint32_t)e->xconfigure.width,(uint32_t)e->xconfigure.height);break;
    case MapNotify:s->visible=1;break;case UnmapNotify:s->visible=0;hue_capture_cancel(s);break;
    case ClientMessage:if(e->xclient.message_type==w->wm_protocols&&e->xclient.format==32&&(Atom)e->xclient.data.l[0]==w->wm_delete)destroy_native(w);break;
    case DestroyNotify:if(w->ic){XDestroyIC(w->ic);w->ic=NULL;}w->window=0;if(!s->destroyed)hue_destroyed(s);break;
    }
}
static int title_valid(const char *title){return title&&*title&&strlen(title)<=INT_MAX;}
static void set_title(struct HueWindow *w,const char *title){
    Atom prop=XInternAtom(w->display,"_NET_WM_NAME",False),utf8=XInternAtom(w->display,"UTF8_STRING",False);
    XChangeProperty(w->display,w->window,prop,utf8,8,PropModeReplace,(const unsigned char*)title,(int)strlen(title));
    XStoreName(w->display,w->window,title);XFlush(w->display);
}
void *hue_window_create(const char *title,uint32_t width,uint32_t height,int32_t *status){
    if(!title_valid(title)||!width||!height||width>65535||height>65535){*status=1;return NULL;}
    struct HueWindow *w=calloc(1,sizeof(*w));if(!w){*status=2;return NULL;}
    w->owner=pthread_self();w->display=XOpenDisplay(NULL);if(!w->display){free(w);*status=1;return NULL;}
    int screen=DefaultScreen(w->display);
    w->window=XCreateSimpleWindow(w->display,RootWindow(w->display,screen),0,0,width,height,0,BlackPixel(w->display,screen),WhitePixel(w->display,screen));
    if(!w->window){XCloseDisplay(w->display);free(w);*status=1;return NULL;}
    XSelectInput(w->display,w->window,StructureNotifyMask|KeyPressMask|KeyReleaseMask|FocusChangeMask|PointerMotionMask|EnterWindowMask|LeaveWindowMask|ButtonPressMask|ButtonReleaseMask);
    w->wm_protocols=XInternAtom(w->display,"WM_PROTOCOLS",False);w->wm_delete=XInternAtom(w->display,"WM_DELETE_WINDOW",False);
    XSetWMProtocols(w->display,w->window,&w->wm_delete,1);set_title(w,title);
    Bool supported=False;XkbSetDetectableAutoRepeat(w->display,True,&supported);
    w->im=XOpenIM(w->display,NULL,NULL,NULL);
    if(w->im)w->ic=XCreateIC(w->im,XNInputStyle,XIMPreeditNothing|XIMStatusNothing,XNClientWindow,w->window,XNFocusWindow,w->window,NULL);
    XMapWindow(w->display,w->window);XFlush(w->display);
    w->input.visible=1;hue_resize(&w->input,width,height);*status=0;return w;
}
uint8_t hue_window_poll_input(void *opaque,struct HueInputEvent *out){
    struct HueWindow *w=opaque;if(!owns(w)||!out)return 0;
    while(w->input.head==w->input.tail&&!w->input.destroyed&&XPending(w->display)){XEvent e;XNextEvent(w->display,&e);dispatch(w,&e);}
    return (uint8_t)hue_pop(&w->input,out);
}
uint8_t hue_window_wait_input(void *opaque,struct HueInputEvent *out){
    struct HueWindow *w=opaque;if(!owns(w)||!out)return 0;
    for(;;){if(hue_window_poll_input(w,out))return 1;if(w->input.destroyed)return 0;XEvent e;XNextEvent(w->display,&e);dispatch(w,&e);}
}
uint8_t hue_window_set_title(void *opaque,const char *title){struct HueWindow *w=opaque;if(!live(w)||!title_valid(title))return 0;set_title(w,title);return 1;}
uint8_t hue_window_set_size(void *opaque,uint32_t width,uint32_t height){struct HueWindow*w=opaque;if(!live(w)||!width||!height||width>65535||height>65535)return 0;XResizeWindow(w->display,w->window,width,height);XFlush(w->display);return 1;}
uint8_t hue_window_set_visible(void *opaque,uint8_t visible){struct HueWindow*w=opaque;if(!live(w)||visible>1)return 0;if(visible)XMapWindow(w->display,w->window);else XUnmapWindow(w->display,w->window);XFlush(w->display);w->input.visible=visible;return 1;}
uint8_t hue_window_request_close(void *opaque){struct HueWindow*w=opaque;if(!live(w))return 0;destroy_native(w);return 1;}
uint64_t hue_window_native_window(void *opaque){struct HueWindow*w=opaque;return live(w)?(uint64_t)w->window:0;}
uint64_t hue_window_native_display(void *opaque){struct HueWindow*w=opaque;return live(w)?(uint64_t)(uintptr_t)w->display:0;}
void hue_window_close(void *opaque){struct HueWindow*w=opaque;if(!owns(w))return;destroy_native(w);if(w->im)XCloseIM(w->im);XCloseDisplay(w->display);free(w);}
#define HUE_WINDOW_TYPE struct HueWindow
#define HUE_WINDOW_OWNS(w) owns(w)
#include "queries.h"
