/* Cocoa provider. AppKit owns the main-thread event loop; NSWindow dispatch
 * routes each event to the owning native window and independent input state. */
#import <AppKit/AppKit.h>
#include <stdlib.h>
#include <limits.h>
#include <math.h>
#include "common.h"
struct HueWindow;
@interface HueCocoaWindow : NSWindow { @public struct HueWindow *owner; }
@end
@interface HueCocoaView : NSView { @public struct HueWindow *owner; NSTrackingArea *tracking; }
@end
@interface HueCocoaDelegate : NSObject <NSWindowDelegate> { @public struct HueWindow *owner; }
@end
struct HueWindow {
    HueCocoaWindow *window;
    HueCocoaView *view;
    HueCocoaDelegate *delegate;
    struct HueInputState input;
};
static int owns(const struct HueWindow*w){return w&&[NSThread isMainThread];}
static int live(const struct HueWindow*w){return owns(w)&&w->window&&!w->input.destroyed;}
static int32_t coord(CGFloat v){if(!isfinite(v))return 0;if(v>INT32_MAX)return INT32_MAX;if(v<INT32_MIN)return INT32_MIN;return (int32_t)llround(v);}
static uint32_t dimension(CGFloat v){return !isfinite(v)||v<=0?0:v>=UINT32_MAX?UINT32_MAX:(uint32_t)llround(v);}
static void size_event(struct HueWindow*w){
    NSRect backing=[w->view convertRectToBacking:w->view.bounds];
    uint32_t x=dimension(backing.size.width),y=dimension(backing.size.height);
    if(x!=w->input.width||y!=w->input.height)hue_resize(&w->input,x,y);
}
static NSPoint mouse_point(struct HueWindow*w,NSEvent*event){
    return [w->view convertPointToBacking:[w->view convertPoint:event.locationInWindow fromView:nil]];
}
static uint32_t button(NSInteger b){return b==0?1:b==1?2:b==2?3:b==3?4:b==4?5:0;}
static uint32_t key_for(NSEvent *event){
    NSString *str=event.charactersIgnoringModifiers;
    unichar ch=str.length?[str characterAtIndex:0]:0;
    if(ch>='a'&&ch<='z')return ch-'a'+'A';
    if((ch>='A'&&ch<='Z')||(ch>='0'&&ch<='9'))return ch;
    if(ch>=NSF1FunctionKey&&ch<=NSF24FunctionKey)return 112u+(uint32_t)(ch-NSF1FunctionKey);
    switch(ch){
    case 8:case 127:return 8;case 9:return 9;case 10:case 13:return 13;case 27:return 27;case ' ':return 32;
    case NSPageUpFunctionKey:return 33;case NSPageDownFunctionKey:return 34;case NSEndFunctionKey:return 35;case NSHomeFunctionKey:return 36;
    case NSLeftArrowFunctionKey:return 37;case NSUpArrowFunctionKey:return 38;case NSRightArrowFunctionKey:return 39;case NSDownArrowFunctionKey:return 40;
    case NSInsertFunctionKey:return 45;case NSDeleteFunctionKey:return 46;
    case ';':return 186;case '=':return 187;case ',':return 188;case '-':return 189;case '.':return 190;case '/':return 191;
    case '`':return 192;case '[':return 219;case '\\':return 220;case ']':return 221;case '\'':return 222;
    default:return 0;
    }
}
static void text_for(struct HueInputState *s,NSString *string){
    for(NSUInteger i=0;i<string.length;i++){
        uint32_t cp=[string characterAtIndex:i];
        if(cp>=0xd800&&cp<=0xdbff&&i+1<string.length){
            uint32_t b=[string characterAtIndex:i+1];if(b>=0xdc00&&b<=0xdfff){cp=0x10000+((cp-0xd800)<<10)+(b-0xdc00);i++;}
        }
        if(cp<0xf700||cp>0xf8ff)hue_text(s,cp);
    }
}
static void modifiers(struct HueInputState*s,NSEventModifierFlags flags){
    const uint32_t keys[]={16,17,18,91};
    const NSEventModifierFlags masks[]={NSEventModifierFlagShift,NSEventModifierFlagControl,NSEventModifierFlagOption,NSEventModifierFlagCommand};
    for(unsigned i=0;i<4;i++){int down=(flags&masks[i])!=0;if(down!=(s->keys[keys[i]]!=0))hue_key(s,keys[i],down,0);}
}
@implementation HueCocoaWindow
- (void)sendEvent:(NSEvent*)event {
    struct HueWindow*w=owner;
    if(w&&!w->input.destroyed){
        struct HueInputState*s=&w->input;
        switch(event.type){
        case NSEventTypeKeyDown:{
            uint32_t k=key_for(event);if(k)hue_key(s,k,1,event.isARepeat);
            if(!(event.modifierFlags&(NSEventModifierFlagCommand|NSEventModifierFlagControl)))text_for(s,event.characters);
            break;}
        case NSEventTypeKeyUp:{uint32_t k=key_for(event);if(k)hue_key(s,k,0,0);break;}
        case NSEventTypeFlagsChanged:modifiers(s,event.modifierFlags);break;
        case NSEventTypeMouseMoved:case NSEventTypeLeftMouseDragged:case NSEventTypeRightMouseDragged:case NSEventTypeOtherMouseDragged:{
            NSPoint p=mouse_point(w,event);hue_move(s,coord(p.x),coord(p.y));break;}
        case NSEventTypeLeftMouseDown:case NSEventTypeRightMouseDown:case NSEventTypeOtherMouseDown:
        case NSEventTypeLeftMouseUp:case NSEventTypeRightMouseUp:case NSEventTypeOtherMouseUp:{
            int down=event.type==NSEventTypeLeftMouseDown||event.type==NSEventTypeRightMouseDown||event.type==NSEventTypeOtherMouseDown;
            uint32_t b=button(event.buttonNumber);NSPoint p=mouse_point(w,event);if(b)hue_button(s,b,down,coord(p.x),coord(p.y));break;}
        case NSEventTypeScrollWheel:{
            NSPoint p=mouse_point(w,event);
            /* One conventional wheel tick is 120. Precision scrolling retains
             * smaller increments in the same signed integer units. */
            CGFloat scale=event.hasPreciseScrollingDeltas?12.0:120.0;
            hue_scroll(s,coord(event.scrollingDeltaX*scale),coord(event.scrollingDeltaY*scale),coord(p.x),coord(p.y));break;}
        default:break;
        }
    }
    [super sendEvent:event];
}
@end
@implementation HueCocoaView
- (BOOL)isFlipped {return YES;}
- (BOOL)acceptsFirstResponder {return YES;}
- (void)updateTrackingAreas {
    if(tracking){[self removeTrackingArea:tracking];[tracking release];tracking=nil;}
    tracking=[[NSTrackingArea alloc] initWithRect:NSZeroRect options:NSTrackingMouseEnteredAndExited|NSTrackingActiveInKeyWindow|NSTrackingInVisibleRect owner:self userInfo:nil];
    [self addTrackingArea:tracking];[super updateTrackingAreas];
}
- (void)mouseEntered:(NSEvent*)event {(void)event;if(owner){owner->input.inside=1;hue_simple(&owner->input,HUE_WINDOW_MOUSE_ENTERED);}}
- (void)mouseExited:(NSEvent*)event {(void)event;if(owner){owner->input.inside=0;hue_simple(&owner->input,HUE_WINDOW_MOUSE_LEFT);}}
- (void)dealloc {if(tracking){[self removeTrackingArea:tracking];[tracking release];}[super dealloc];}
@end
@implementation HueCocoaDelegate
- (void)windowDidBecomeKey:(NSNotification*)n {(void)n;if(owner)hue_focus(&owner->input,1);}
- (void)windowDidResignKey:(NSNotification*)n {(void)n;if(owner)hue_focus(&owner->input,0);}
- (void)windowDidResize:(NSNotification*)n {(void)n;if(owner)size_event(owner);}
- (void)windowDidChangeBackingProperties:(NSNotification*)n {(void)n;if(owner)size_event(owner);}
- (void)windowDidMiniaturize:(NSNotification*)n {(void)n;if(owner){owner->input.visible=0;hue_capture_cancel(&owner->input);}}
- (void)windowDidDeminiaturize:(NSNotification*)n {(void)n;if(owner)owner->input.visible=1;}
- (void)windowWillClose:(NSNotification*)n {(void)n;if(owner&&!owner->input.destroyed)hue_destroyed(&owner->input);}
@end
static NSString *title_utf8(const char *title){return title&&*title?[NSString stringWithUTF8String:title]:nil;}
static int valid_size(uint32_t w,uint32_t h){return w&&h&&w<INT_MAX&&h<INT_MAX;}
void *hue_window_create(const char *title,uint32_t width,uint32_t height,int32_t *status){
    if(![NSThread isMainThread]||!valid_size(width,height)){*status=1;return NULL;}
    @autoreleasepool {
        NSString *label=title_utf8(title);if(!label){*status=1;return NULL;}
        [NSApplication sharedApplication];
        static int initialized=0;
        if(!initialized){if(!NSApp.isRunning){[NSApp setActivationPolicy:NSApplicationActivationPolicyRegular];[NSApp finishLaunching];}initialized=1;}
        struct HueWindow*w=calloc(1,sizeof(*w));if(!w){*status=2;return NULL;}
        NSRect rect=NSMakeRect(0,0,width,height);
        w->window=[[HueCocoaWindow alloc] initWithContentRect:rect styleMask:NSWindowStyleMaskTitled|NSWindowStyleMaskClosable|NSWindowStyleMaskResizable|NSWindowStyleMaskMiniaturizable backing:NSBackingStoreBuffered defer:NO];
        w->view=[[HueCocoaView alloc] initWithFrame:rect];w->delegate=[[HueCocoaDelegate alloc] init];
        if(!w->window||!w->view||!w->delegate){[w->delegate release];[w->view release];[w->window release];free(w);*status=2;return NULL;}
        w->window->owner=w;w->view->owner=w;w->delegate->owner=w;
        [w->window setReleasedWhenClosed:NO];[w->window setDelegate:w->delegate];[w->window setContentView:w->view];
        [w->window setTitle:label];[w->window setAcceptsMouseMovedEvents:YES];
        [w->window makeFirstResponder:w->view];
        [w->window setContentSize:[w->view convertSizeFromBacking:NSMakeSize(width,height)]];
        [w->window center];[w->window makeKeyAndOrderFront:nil];w->input.visible=1;size_event(w);
        *status=0;return w;
    }
}
static uint8_t pump(struct HueWindow*w,struct HueInputEvent*out,int wait){
    if(!owns(w)||!out)return 0;
    @autoreleasepool {
        for(;;){
            if(hue_pop(&w->input,out))return 1;if(w->input.destroyed)return 0;
            NSEvent *event=[NSApp nextEventMatchingMask:NSEventMaskAny untilDate:wait?[NSDate distantFuture]:[NSDate distantPast] inMode:NSDefaultRunLoopMode dequeue:YES];
            if(!event){
                // Non-blocking polling must also service ready main-run-loop
                // sources (Core Animation and Metal presentation callbacks).
                // Otherwise a render loop with no input can starve them.
                CFRunLoopRunInMode(kCFRunLoopDefaultMode,0,true);
                [NSApp updateWindows];
                return hue_pop(&w->input,out);
            }
            [NSApp sendEvent:event];[NSApp updateWindows];
        }
    }
}
uint8_t hue_window_poll_input(void*o,struct HueInputEvent*out){return pump(o,out,0);}
uint8_t hue_window_wait_input(void*o,struct HueInputEvent*out){return pump(o,out,1);}
uint8_t hue_window_set_title(void *o,const char *title){struct HueWindow*w=o;if(!live(w))return 0;@autoreleasepool{NSString*label=title_utf8(title);if(!label)return 0;[w->window setTitle:label];return 1;}}
uint8_t hue_window_set_size(void *o,uint32_t width,uint32_t height){struct HueWindow*w=o;if(!live(w)||!valid_size(width,height))return 0;@autoreleasepool{[w->window setContentSize:[w->view convertSizeFromBacking:NSMakeSize(width,height)]];size_event(w);return 1;}}
uint8_t hue_window_set_visible(void *o,uint8_t visible){struct HueWindow*w=o;if(!live(w)||visible>1)return 0;@autoreleasepool{if(visible)[w->window orderFrontRegardless];else{[w->window orderOut:nil];hue_capture_cancel(&w->input);}w->input.visible=visible;return 1;}}
uint8_t hue_window_request_close(void *o){struct HueWindow*w=o;if(!live(w))return 0;@autoreleasepool{[w->window close];return 1;}}
uint64_t hue_window_native_window(void *o){struct HueWindow*w=o;return live(w)?(uint64_t)(uintptr_t)w->window:0;}
uint64_t hue_window_native_display(void *o){(void)o;return 0;}
void hue_window_close(void *o){
    struct HueWindow*w=o;if(!owns(w))return;
    @autoreleasepool {
        if(!w->input.destroyed)[w->window close];
        [w->window setDelegate:nil];w->window->owner=NULL;w->view->owner=NULL;w->delegate->owner=NULL;
        [w->delegate release];[w->view release];[w->window release];free(w);
    }
}
#define HUE_WINDOW_TYPE struct HueWindow
#define HUE_WINDOW_OWNS(w) owns(w)
#include "queries.h"
