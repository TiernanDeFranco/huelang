#ifndef HUE_WIN32_HANDLE_KINDS_H
#define HUE_WIN32_HANDLE_KINDS_H
#include <stdint.h>

/* Nominal, incomplete tags: the native values are Win32 HANDLEs, not
 * dereferenceable C structs. The tags distinguish resource protocols. */
typedef struct WinFile WinFile;
typedef struct WinEvent WinEvent;

WinFile *sdk_file_open(int32_t missing);
int32_t sdk_file_read_byte(WinFile *file);
void sdk_file_close(WinFile *file);
WinEvent *sdk_event_create(void);
int32_t sdk_event_signal(WinEvent *event);
int32_t sdk_event_is_signaled(const WinEvent *event);
void sdk_event_close(WinEvent *event);

#endif
