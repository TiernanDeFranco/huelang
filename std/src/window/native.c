/* Win32 provider. API is shared with X11 and Cocoa. */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <windowsx.h>
#include <stdlib.h>
#include <limits.h>
#include "common.h"

struct HueWindow { HWND hwnd; DWORD owner; struct HueInputState input; uint16_t surrogate; };
static const wchar_t HUE_WINDOW_CLASS[]=L"HueWindowClass";
static int owns(const struct HueWindow *w){return w && w->owner==GetCurrentThreadId();}
static int live(const struct HueWindow *w){return owns(w) && w->hwnd && !w->input.destroyed;}
static uint32_t button_for(UINT msg,WPARAM wparam){
    switch(msg){
    case WM_LBUTTONDOWN:case WM_LBUTTONUP:return 1;
    case WM_RBUTTONDOWN:case WM_RBUTTONUP:return 2;
    case WM_MBUTTONDOWN:case WM_MBUTTONUP:return 3;
    default:return GET_XBUTTON_WPARAM(wparam)==XBUTTON1?4:5;
    }
}
static void input_char(struct HueWindow *w,uint32_t u){
    if(u>=0xd800 && u<=0xdbff){w->surrogate=(uint16_t)u;return;}
    if(u>=0xdc00 && u<=0xdfff){
        if(w->surrogate){uint32_t cp=0x10000u+(((uint32_t)w->surrogate-0xd800u)<<10)+(u-0xdc00u);w->surrogate=0;hue_text(&w->input,cp);}
        return;
    }
    w->surrogate=0;hue_text(&w->input,u);
}
/* Preserve physical modifier identity and distinguish keypad Enter. */
static uint32_t hue_win_key(uint32_t key,LPARAM params){
    const uintptr_t bits=(uintptr_t)params;
    const int extended=(bits&(1u<<24))!=0;
    if(key==VK_SHIFT){
        UINT side=MapVirtualKeyW((UINT)((bits>>16)&255u),MAPVK_VSC_TO_VK_EX);
        return side==VK_LSHIFT||side==VK_RSHIFT?side:key;
    }
    if(key==VK_CONTROL)return extended?VK_RCONTROL:VK_LCONTROL;
    if(key==VK_MENU)return extended?VK_RMENU:VK_LMENU;
    if(key==VK_RETURN&&extended)return HUE_KEY_NUMPAD_ENTER;
    return key;
}
static LRESULT CALLBACK hue_window_proc(HWND hwnd,UINT message,WPARAM wp,LPARAM lp){
    struct HueWindow *w=(struct HueWindow*)GetWindowLongPtrW(hwnd,GWLP_USERDATA);
    if(message==WM_NCCREATE){
        const CREATESTRUCTW *create=(const CREATESTRUCTW*)lp;
        w=(struct HueWindow*)create->lpCreateParams;
        SetWindowLongPtrW(hwnd,GWLP_USERDATA,(LONG_PTR)w);w->hwnd=hwnd;
    }
    if(!w)return DefWindowProcW(hwnd,message,wp,lp);
    struct HueInputState *s=&w->input;
    switch(message){
    case WM_KEYDOWN:case WM_SYSKEYDOWN:
        hue_key(s,hue_win_key((uint32_t)wp,lp),1,(lp&(1L<<30))!=0);
        if(message==WM_SYSKEYDOWN)return DefWindowProcW(hwnd,message,wp,lp);return 0;
    case WM_KEYUP:case WM_SYSKEYUP:
        hue_key(s,hue_win_key((uint32_t)wp,lp),0,0);
        if(message==WM_SYSKEYUP)return DefWindowProcW(hwnd,message,wp,lp);return 0;
    case WM_CHAR:input_char(w,(uint32_t)wp);return 0;
    case WM_UNICHAR:if(wp==UNICODE_NOCHAR)return TRUE;input_char(w,(uint32_t)wp);return 0;
    case WM_SETFOCUS:hue_focus(s,1);return 0;
    case WM_KILLFOCUS:
        w->surrogate=0;hue_focus(s,0);if(GetCapture()==hwnd)ReleaseCapture();return 0;
    case WM_MOUSEMOVE:
        if(!s->inside){TRACKMOUSEEVENT track={sizeof(track),TME_LEAVE,hwnd,0};TrackMouseEvent(&track);s->inside=1;hue_simple(s,HUE_WINDOW_MOUSE_ENTERED);}
        hue_move(s,GET_X_LPARAM(lp),GET_Y_LPARAM(lp));return 0;
    case WM_MOUSELEAVE:s->inside=0;hue_simple(s,HUE_WINDOW_MOUSE_LEFT);return 0;
    case WM_LBUTTONDOWN:case WM_RBUTTONDOWN:case WM_MBUTTONDOWN:case WM_XBUTTONDOWN:
        SetCapture(hwnd);hue_button(s,button_for(message,wp),1,GET_X_LPARAM(lp),GET_Y_LPARAM(lp));return message==WM_XBUTTONDOWN?TRUE:0;
    case WM_LBUTTONUP:case WM_RBUTTONUP:case WM_MBUTTONUP:case WM_XBUTTONUP:
        hue_button(s,button_for(message,wp),0,GET_X_LPARAM(lp),GET_Y_LPARAM(lp));
        if(!s->buttons[1]&&!s->buttons[2]&&!s->buttons[3]&&!s->buttons[4]&&!s->buttons[5]&&GetCapture()==hwnd)ReleaseCapture();
        return message==WM_XBUTTONUP?TRUE:0;
    case WM_CAPTURECHANGED:hue_capture_cancel(s);return 0;
    case WM_CANCELMODE:hue_capture_cancel(s);if(GetCapture()==hwnd)ReleaseCapture();return 0;
    case WM_MOUSEWHEEL:case WM_MOUSEHWHEEL:{
        POINT p={GET_X_LPARAM(lp),GET_Y_LPARAM(lp)};ScreenToClient(hwnd,&p);
        int delta=GET_WHEEL_DELTA_WPARAM(wp);
        hue_scroll(s,message==WM_MOUSEHWHEEL?delta:0,message==WM_MOUSEWHEEL?delta:0,p.x,p.y);return 0;
    }
    case WM_SIZE:{
        RECT r;if(GetClientRect(hwnd,&r))hue_resize(s,(uint32_t)(r.right-r.left),(uint32_t)(r.bottom-r.top));return 0;
    }
    case WM_SHOWWINDOW:s->visible=(uint8_t)(wp!=0);break;
    case WM_CLOSE:DestroyWindow(hwnd);return 0;
    case WM_DESTROY:w->hwnd=NULL;hue_destroyed(s);return 0;
    case WM_NCDESTROY:SetWindowLongPtrW(hwnd,GWLP_USERDATA,0);return DefWindowProcW(hwnd,message,wp,lp);
    }
    return DefWindowProcW(hwnd,message,wp,lp);
}
static int register_class(void){
    WNDCLASSW klass={0};klass.lpfnWndProc=hue_window_proc;klass.hInstance=GetModuleHandleW(NULL);
    klass.lpszClassName=HUE_WINDOW_CLASS;klass.hCursor=LoadCursorW(NULL,MAKEINTRESOURCEW(32512));
    if(RegisterClassW(&klass))return 1;
    if(GetLastError()!=ERROR_CLASS_ALREADY_EXISTS)return 0;
    WNDCLASSW old={0};return GetClassInfoW(klass.hInstance,HUE_WINDOW_CLASS,&old)&&old.lpfnWndProc==hue_window_proc;
}
static int to_title(const char *title,wchar_t out[1024]){
    return title&&*title&&MultiByteToWideChar(CP_UTF8,MB_ERR_INVALID_CHARS,title,-1,out,1024)>0;
}
static int outer_size(uint32_t width,uint32_t height,DWORD style,DWORD ex,int *w,int *h){
    if(!width||!height||width>INT_MAX-65536u||height>INT_MAX-65536u)return 0;
    RECT r={0,0,(LONG)width,(LONG)height};if(!AdjustWindowRectEx(&r,style,FALSE,ex))return 0;
    int64_t x=(int64_t)r.right-r.left,y=(int64_t)r.bottom-r.top;
    if(x<=0||y<=0||x>INT_MAX||y>INT_MAX)return 0;*w=(int)x;*h=(int)y;return 1;
}
void *hue_window_create(const char *title,uint32_t width,uint32_t height,int32_t *status){
    wchar_t label[1024];int x,y;
    if(!to_title(title,label)||!outer_size(width,height,WS_OVERLAPPEDWINDOW,0,&x,&y)||!register_class()){*status=1;return NULL;}
    struct HueWindow *w=calloc(1,sizeof(*w));if(!w){*status=2;return NULL;}
    w->owner=GetCurrentThreadId();
    HWND hwnd=CreateWindowExW(0,HUE_WINDOW_CLASS,label,WS_OVERLAPPEDWINDOW,CW_USEDEFAULT,CW_USEDEFAULT,x,y,NULL,NULL,GetModuleHandleW(NULL),w);
    if(!hwnd){free(w);*status=1;return NULL;}
    ShowWindow(hwnd,SW_SHOWNOACTIVATE);UpdateWindow(hwnd);w->input.visible=1;
    *status=0;return w;
}
uint8_t hue_window_poll_input(void *opaque,struct HueInputEvent *out){
    struct HueWindow *w=opaque;if(!owns(w)||!out)return 0;
    MSG msg;
    while(w->input.head==w->input.tail&&PeekMessageW(&msg,NULL,0,0,PM_REMOVE)){
        if(msg.message==WM_QUIT){hue_simple(&w->input,HUE_WINDOW_CLOSED);break;}
        TranslateMessage(&msg);DispatchMessageW(&msg);
    }
    return (uint8_t)hue_pop(&w->input,out);
}
uint8_t hue_window_wait_input(void *opaque,struct HueInputEvent *out){
    struct HueWindow *w=opaque;if(!owns(w)||!out)return 0;
    for(;;){if(hue_window_poll_input(w,out))return 1;if(w->input.destroyed)return 0;
        if(MsgWaitForMultipleObjectsEx(0,NULL,INFINITE,QS_ALLINPUT,MWMO_INPUTAVAILABLE)==WAIT_FAILED)return 0;}
}
uint8_t hue_window_set_title(void *opaque,const char *title){
    struct HueWindow *w=opaque;wchar_t label[1024];
    return live(w)&&to_title(title,label)&&SetWindowTextW(w->hwnd,label);
}
uint8_t hue_window_set_size(void *opaque,uint32_t width,uint32_t height){
    struct HueWindow *w=opaque;int x,y;if(!live(w))return 0;
    if(!outer_size(width,height,(DWORD)GetWindowLongPtrW(w->hwnd,GWL_STYLE),(DWORD)GetWindowLongPtrW(w->hwnd,GWL_EXSTYLE),&x,&y))return 0;
    return SetWindowPos(w->hwnd,NULL,0,0,x,y,SWP_NOMOVE|SWP_NOZORDER|SWP_NOACTIVATE)!=0;
}
uint8_t hue_window_set_visible(void *opaque,uint8_t visible){
    struct HueWindow *w=opaque;if(!live(w)||visible>1)return 0;
    ShowWindow(w->hwnd,visible?SW_SHOWNOACTIVATE:SW_HIDE);w->input.visible=visible;return 1;
}
uint8_t hue_window_request_close(void *opaque){
    struct HueWindow *w=opaque;return live(w)&&PostMessageW(w->hwnd,WM_CLOSE,0,0);
}
uint64_t hue_window_native_window(void *opaque){struct HueWindow *w=opaque;return live(w)?(uint64_t)(uintptr_t)w->hwnd:0;}
uint64_t hue_window_native_display(void *opaque){(void)opaque;return 0;}
/* Native renderer bridge: the instance must still own a live Win32 window. */
void *hue_window_native_hwnd(void *opaque){struct HueWindow *w=opaque;return live(w)?(void*)w->hwnd:NULL;}
void hue_window_close(void *opaque){
    struct HueWindow *w=opaque;if(!owns(w))return;
    if(w->hwnd&&!w->input.destroyed&&!DestroyWindow(w->hwnd))return;free(w);
}
#define HUE_WINDOW_TYPE struct HueWindow
#define HUE_WINDOW_OWNS(w) owns(w)
#include "queries.h"
