#include "sdk.h"
#include <windows.h>
#include <stdlib.h>

WinFile *sdk_file_open(int32_t missing) {
    const wchar_t *path = missing
        ? L"hue-sdk-confirmed-missing-file.txt" : L"sdk-reader.txt";
    HANDLE file = CreateFileW(path, GENERIC_READ, FILE_SHARE_READ, NULL,
                              OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    // Hue Acquire represents failed acquisition as null, not -1.
    return file == INVALID_HANDLE_VALUE ? NULL : (WinFile *)file;
}

int32_t sdk_file_read_byte(WinFile *file) {
    unsigned char byte = 0;
    DWORD count = 0;
    if (!ReadFile((HANDLE)file, &byte, 1, &count, NULL) || count != 1)
        return -1;
    return (int32_t)byte;
}

WinEvent *sdk_event_create(void) {
    // Unnamed manual-reset event, initially unsignaled. CreateEventW
    // already returns NULL on failure.
    return (WinEvent *)CreateEventW(NULL, TRUE, FALSE, NULL);
}

int32_t sdk_event_signal(WinEvent *event) {
    return SetEvent((HANDLE)event) ? 1 : 0;
}

int32_t sdk_event_is_signaled(const WinEvent *event) {
    DWORD result = WaitForSingleObject((HANDLE)event, 0);
    if (result == WAIT_OBJECT_0) return 1;
    if (result == WAIT_TIMEOUT) return 0;
    return -1;
}

static void close_owned_handle(HANDLE handle) {
    // Release requires successful close on normal return. Never report
    // success to Hue if native CloseHandle unexpectedly fails.
    if (!CloseHandle(handle)) abort();
}

void sdk_file_close(WinFile *file) { close_owned_handle((HANDLE)file); }
void sdk_event_close(WinEvent *event) { close_owned_handle((HANDLE)event); }
