/* Minimal Win32 window/event backend for std::window. */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stdint.h>
#include <stdlib.h>
#include <stddef.h>
#include <limits.h>

enum {
    HUE_WINDOW_NONE = 0,
    HUE_WINDOW_KEY_DOWN = 1,
    HUE_WINDOW_RESIZED = 2,
    HUE_WINDOW_CLOSED = 3,
};

struct HueWindowEvent {
    uint32_t kind;
    uint32_t key;
    uint32_t width;
    uint32_t height;
};

struct HueWindow {
    HWND hwnd;
    struct HueWindowEvent queue[64];
    unsigned head;
    unsigned tail;
    int destroyed;
};

_Static_assert(sizeof(struct HueWindowEvent) == 16, "window event ABI");
_Static_assert(offsetof(struct HueWindowEvent, key) == 4, "window key offset");
_Static_assert(offsetof(struct HueWindowEvent, width) == 8, "window width offset");
_Static_assert(offsetof(struct HueWindowEvent, height) == 12, "window height offset");

static const char *const HUE_WINDOW_CLASS = "HueWindowClass";
static ATOM hue_window_class;

static void hue_window_push(struct HueWindow *window, uint32_t kind, uint32_t key,
                            uint32_t width, uint32_t height) {
    unsigned next = (window->tail + 1u) % 64u;
    if (next == window->head) {
        /* Keep the newest input and resize state available. */
        window->head = (window->head + 1u) % 64u;
    }
    window->queue[window->tail] = (struct HueWindowEvent){kind, key, width, height};
    window->tail = next;
}

static LRESULT CALLBACK hue_window_proc(HWND hwnd, UINT message, WPARAM wparam, LPARAM lparam) {
    struct HueWindow *window = (struct HueWindow *)GetWindowLongPtrA(hwnd, GWLP_USERDATA);
    if (message == WM_NCCREATE) {
        const CREATESTRUCTA *create = (const CREATESTRUCTA *)lparam;
        window = (struct HueWindow *)create->lpCreateParams;
        SetWindowLongPtrA(hwnd, GWLP_USERDATA, (LONG_PTR)window);
        window->hwnd = hwnd;
    }
    if (!window) {
        return DefWindowProcA(hwnd, message, wparam, lparam);
    }
    switch (message) {
    case WM_KEYDOWN:
        hue_window_push(window, HUE_WINDOW_KEY_DOWN, (uint32_t)wparam, 0, 0);
        return 0;
    case WM_SYSKEYDOWN:
        /* Preserve DefWindowProc's Alt+F4 -> WM_CLOSE behavior. */
        hue_window_push(window, HUE_WINDOW_KEY_DOWN, (uint32_t)wparam, 0, 0);
        return DefWindowProcA(hwnd, message, wparam, lparam);
    case WM_SIZE:
        hue_window_push(window, HUE_WINDOW_RESIZED, 0,
                        (uint32_t)LOWORD(lparam), (uint32_t)HIWORD(lparam));
        return 0;
    case WM_CLOSE:
        DestroyWindow(hwnd);
        return 0;
    case WM_DESTROY:
        window->destroyed = 1;
        window->hwnd = NULL;
        hue_window_push(window, HUE_WINDOW_CLOSED, 0, 0, 0);
        return 0;
    case WM_NCDESTROY:
        SetWindowLongPtrA(hwnd, GWLP_USERDATA, 0);
        return DefWindowProcA(hwnd, message, wparam, lparam);
    default:
        return DefWindowProcA(hwnd, message, wparam, lparam);
    }
}

static int hue_window_register_class(void) {
    if (hue_window_class) return 1;
    WNDCLASSA klass = {0};
    klass.lpfnWndProc = hue_window_proc;
    klass.hInstance = GetModuleHandleA(NULL);
    klass.lpszClassName = HUE_WINDOW_CLASS;
    klass.hCursor = LoadCursorA(NULL, IDC_ARROW);
    hue_window_class = RegisterClassA(&klass);
    if (hue_window_class != 0) return 1;
    if (GetLastError() != ERROR_CLASS_ALREADY_EXISTS) return 0;
    WNDCLASSA existing = {0};
    return GetClassInfoA(klass.hInstance, HUE_WINDOW_CLASS, &existing)
        && existing.lpfnWndProc == hue_window_proc;
}

void *hue_window_create(const char *title, uint32_t width, uint32_t height, int32_t *status) {
    if (!title || !*title || width == 0 || height == 0
        || width > (uint32_t)INT_MAX || height > (uint32_t)INT_MAX
        || !hue_window_register_class()) {
        if (status) *status = 1;
        return NULL;
    }
    struct HueWindow *window = calloc(1, sizeof(*window));
    if (!window) {
        if (status) *status = 2;
        return NULL;
    }
    HWND hwnd = CreateWindowExA(0, HUE_WINDOW_CLASS, title, WS_OVERLAPPEDWINDOW,
                                CW_USEDEFAULT, CW_USEDEFAULT, (int)width, (int)height,
                                NULL, NULL, GetModuleHandleA(NULL), window);
    if (!hwnd) {
        free(window);
        if (status) *status = 1;
        return NULL;
    }
    ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    UpdateWindow(hwnd);
    if (status) *status = 0;
    return window;
}

uint8_t hue_window_poll(void *opaque, struct HueWindowEvent *out) {
    struct HueWindow *window = (struct HueWindow *)opaque;
    if (!window || !out) return 0;
    MSG message;
    while (window->head == window->tail && PeekMessageA(&message, NULL, 0, 0, PM_REMOVE)) {
        if (message.message == WM_QUIT) {
            hue_window_push(window, HUE_WINDOW_CLOSED, 0, 0, 0);
            break;
        }
        TranslateMessage(&message);
        DispatchMessageA(&message);
    }
    if (window->head == window->tail) return 0;
    *out = window->queue[window->head];
    window->head = (window->head + 1u) % 64u;
    return 1;
}

uint8_t hue_window_wait_event(void *opaque, struct HueWindowEvent *out) {
    struct HueWindow *window = (struct HueWindow *)opaque;
    if (!window || !out) return 0;
    for (;;) {
        if (hue_window_poll(opaque, out)) return 1;
        if (window->destroyed) return 0;
        const DWORD result = MsgWaitForMultipleObjectsEx(
            0, NULL, INFINITE, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        if (result == WAIT_FAILED) return 0;
    }
}

uint8_t hue_window_set_title(void *opaque, const char *title) {
    struct HueWindow *window = (struct HueWindow *)opaque;
    if (!window || !window->hwnd || !title || !*title) return 0;
    return SetWindowTextA(window->hwnd, title) ? 1u : 0u;
}

void hue_window_close(void *opaque) {
    struct HueWindow *window = (struct HueWindow *)opaque;
    if (!window) return;
    if (window->hwnd && !window->destroyed && !DestroyWindow(window->hwnd)) return;
    free(window);
}
