/* Explicitly trusted code, compiled with the bundle's pinned Cosmopolitan SDK. */
#define _COSMO_SOURCE
#include <dlfcn.h>
#include <libc/dce.h>
#include <limits.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

typedef double (__attribute__((ms_abi)) *windows_mix)(int32_t, double, int32_t);
typedef double (*linux_mix)(int32_t, double, int32_t);

/* Keep incompatible call conventions in separate functions: GCC can otherwise
   merge the two indirect calls even when the pointer casts differ. */
__attribute__((noipa))
static double call_windows(void *symbol) {
    return ((windows_mix)symbol)(4, 1.25, 3);
}

static int fail(int status, const char *operation) {
    const char *detail = cosmo_dlerror();
    fprintf(stderr, "%s: %s\n", operation, detail ? detail : "no loader detail");
    return status;
}

int32_t hue_bundle_sample(double *out) {
    const int windows = IsWindows();
    const char *path = windows ? "./plugin.dll" : "./plugin.so";
    char resolved[PATH_MAX];
    /* An explicit path keeps Windows from finding a same-named DLL in the
       executable directory or on its search path instead of this directory. */
    if (!realpath(path, resolved)) {
        perror(path);
        return 10;
    }
    void *library = cosmo_dlopen(resolved, RTLD_NOW | RTLD_LOCAL);
    if (!library) return fail(10, path);
    void *symbol = cosmo_dlsym(library, "mix");
    if (!symbol) {
        int status = fail(11, "mix");
        cosmo_dlclose(library);
        return status;
    }

    if (windows) {
        *out = call_windows(symbol);
    } else {
        /* Use Cosmopolitan's native-libc bridge on Linux, not a raw call. */
        linux_mix call = (linux_mix)cosmo_dltramp(symbol);
        if (!call) {
            cosmo_dlclose(library);
            return 12;
        }
        *out = call(4, 1.25, 3);
    }
    if (cosmo_dlclose(library)) return fail(13, path);
    return 0;
}
