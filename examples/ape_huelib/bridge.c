#define _COSMO_SOURCE
#include "hue_libraries.h"
#include <dlfcn.h>
#include <libc/dce.h>
#include <stdint.h>
#include <stdio.h>

typedef int32_t (__attribute__((ms_abi)) *WindowsScore)(int32_t);
typedef int32_t (*LinuxScore)(int32_t);

/* Isolate Windows argument passing from the Linux call during optimization. */
__attribute__((noipa))
static int32_t windows_score(void *symbol, int32_t n) {
    return ((WindowsScore)symbol)(n);
}

int32_t call_score(int32_t n, int32_t *out) {
    HueLibrary library;
    int status = hue_library_open(&library, "score");
    if (status) return status;
    void *symbol = cosmo_dlsym(library.handle, "score");
    if (!symbol) {
        const char *detail = cosmo_dlerror();
        fprintf(stderr, "score: %s\n", detail ? detail : "symbol not found");
        status = 5;
    } else if (IsWindows()) {
        *out = windows_score(symbol, n);
    } else {
        LinuxScore score = (LinuxScore)cosmo_dltramp(symbol);
        if (score) *out = score(n);
        else status = 6;
    }
    if (hue_library_close(&library)) return 7;
    return status;
}
