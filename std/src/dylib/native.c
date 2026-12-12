/* Hosted std::dylib.  Only a reviewed C adapter can use the symbol bridge.
 * The module and its dependencies must be trusted, including init/fini code. */
#include <stdint.h>
#include <stdlib.h>

#if defined(__COSMOPOLITAN__)
#error "std::dylib requires a native host; use the dedicated APE bridge"
#elif defined(_WIN32)
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
typedef HMODULE Module;
#elif defined(__linux__) || defined(__APPLE__)
#include <dlfcn.h>
typedef void *Module;
#else
#error "std::dylib requires Windows, Linux or macOS"
#endif

/* The OS may return the same handle from two opens. Give each open its own
 * identity and load reference to satisfy Acquire/Release. */
typedef struct { Module module; } Library;
typedef void (*HueDylibSymbol)(void);

enum { HUE_DL_OK, HUE_DL_INVALID_PATH, HUE_DL_OPEN_FAILED, HUE_DL_NO_MEMORY };

#ifdef _WIN32
static int separator(char ch) { return ch == '/' || ch == '\\'; }

static Module open_module(const char *path, int32_t *status) {
    const int drive = (path[0] >= 'A' && path[0] <= 'Z') ||
                      (path[0] >= 'a' && path[0] <= 'z');
    if (!(drive && path[1] == ':' && separator(path[2])) &&
        !(path[0] == '.' && separator(path[1]))) {
        *status = HUE_DL_INVALID_PATH;
        return NULL;
    }
    int count = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, path, -1, NULL, 0);
    if (!count) { *status = HUE_DL_INVALID_PATH; return NULL; }
    wchar_t *wide = malloc((size_t)count * sizeof(*wide));
    if (!wide) { *status = HUE_DL_NO_MEMORY; return NULL; }
    if (!MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, path, -1, wide, count)) {
        free(wide);
        *status = HUE_DL_INVALID_PATH;
        return NULL;
    }
    /* Resolve the explicit path once. Do not retry using the ambient DLL path. */
    const DWORD capacity = 32768;
    wchar_t *full = malloc((size_t)capacity * sizeof(*full));
    if (!full) { free(wide); *status = HUE_DL_NO_MEMORY; return NULL; }
    DWORD n = GetFullPathNameW(wide, capacity, full, NULL);
    free(wide);
    HMODULE module = NULL;
    if (n && n < capacity) {
        module = LoadLibraryExW(full, NULL, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR |
                                           LOAD_LIBRARY_SEARCH_SYSTEM32);
    } else {
        *status = HUE_DL_INVALID_PATH;
    }
    free(full);
    return module;
}
#else
static Module open_module(const char *path, int32_t *status) {
    if (!(path[0] == '/' || (path[0] == '.' && path[1] == '/'))) {
        *status = HUE_DL_INVALID_PATH;
        return NULL;
    }
    return dlopen(path, RTLD_NOW | RTLD_LOCAL);
}
#endif

void *hue_dylib_open(const char *path, int32_t *status) {
    *status = HUE_DL_OPEN_FAILED;
    Library *library = malloc(sizeof(*library));
    if (!library) { *status = HUE_DL_NO_MEMORY; return NULL; }
    library->module = open_module(path, status);
    if (!library->module) { free(library); return NULL; }
    *status = HUE_DL_OK;
    return library;
}

/* For trusted C adapters only. Do not retain this address, return it to
 * Hue, or call it with anything except its true C ABI. */
HueDylibSymbol hue_dylib_lookup(void *handle, const char *name) {
    Library *library = handle;
    if (!name[0]) return NULL;
#ifdef _WIN32
    return (HueDylibSymbol)GetProcAddress(library->module, name);
#else
    return (HueDylibSymbol)dlsym(library->module, name);
#endif
}

int32_t hue_dylib_has(void *handle, const char *name) {
    return hue_dylib_lookup(handle, name) != NULL;
}

void hue_dylib_close(void *handle) {
    Library *library = handle;
#ifdef _WIN32
    (void)FreeLibrary(library->module);
#else
    (void)dlclose(library->module);
#endif
    free(library);
}
