/* Borrowed byte buffers and opened resources for std::fs. */
#ifndef _WIN32
#define _POSIX_C_SOURCE 200809L
#define _FILE_OFFSET_BITS 64
#endif

#include "opaque.h"
#include <errno.h>
#include <limits.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <wchar.h>

_Static_assert(sizeof(size_t) == sizeof(uint64_t), "std::fs uses the x64 Hue ABI");

#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <io.h>
#include <sys/stat.h>
#else
#include <dirent.h>
#include <sys/stat.h>
#include <unistd.h>
#endif

/* Keep these stable across the two host ABIs. */
enum {
    HUE_FS_OK = 0,
    HUE_FS_NOT_FOUND = 1,
    HUE_FS_PERMISSION = 2,
    HUE_FS_INVALID = 3,
    HUE_FS_NO_MEMORY = 4,
    HUE_FS_IO = 5,
    HUE_FS_LIMIT = 6,
    HUE_FS_END = 7
};

struct HueFsFile {
    FILE *stream;
    int writing;
};

struct FileMetadata {
    int64_t bytes;
    int64_t modified_seconds;
    int32_t kind;
};

_Static_assert(sizeof(struct FileMetadata) == 24, "FileMetadata size");
_Static_assert(_Alignof(struct FileMetadata) == 8, "FileMetadata alignment");
_Static_assert(offsetof(struct FileMetadata, modified_seconds) == 8, "FileMetadata time offset");
_Static_assert(offsetof(struct FileMetadata, kind) == 16, "FileMetadata kind offset");

struct HueFsDirectory {
#ifdef _WIN32
    HANDLE search;
    WIN32_FIND_DATAW entry;
    int pending;
    int done;
#else
    DIR *stream;
    struct dirent *pending;
#endif
};

static int32_t hue_fs_errno(int error) {
    switch (error) {
    case ENOENT: return HUE_FS_NOT_FOUND;
    case EACCES:
    case EPERM: return HUE_FS_PERMISSION;
    case EINVAL:
    case ENAMETOOLONG: return HUE_FS_INVALID;
    case ENOMEM: return HUE_FS_NO_MEMORY;
    default: return HUE_FS_IO;
    }
}

#ifdef _WIN32
static int32_t hue_fs_windows_error(DWORD error) {
    switch (error) {
    case ERROR_FILE_NOT_FOUND:
    case ERROR_PATH_NOT_FOUND: return HUE_FS_NOT_FOUND;
    case ERROR_ACCESS_DENIED:
    case ERROR_SHARING_VIOLATION: return HUE_FS_PERMISSION;
    case ERROR_INVALID_NAME:
    case ERROR_NO_UNICODE_TRANSLATION: return HUE_FS_INVALID;
    case ERROR_NOT_ENOUGH_MEMORY:
    case ERROR_OUTOFMEMORY: return HUE_FS_NO_MEMORY;
    default: return HUE_FS_IO;
    }
}

static wchar_t *hue_fs_wide_path(const char *path, size_t spare, int32_t *status) {
    const int count = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, path, -1, NULL, 0);
    if (!count) {
        *status = hue_fs_windows_error(GetLastError());
        return NULL;
    }
    if ((size_t)count > SIZE_MAX / sizeof(wchar_t) - spare) {
        *status = HUE_FS_LIMIT;
        return NULL;
    }
    wchar_t *wide = malloc(((size_t)count + spare) * sizeof(*wide));
    if (!wide) {
        *status = HUE_FS_NO_MEMORY;
        return NULL;
    }
    if (!MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, path, -1, wide, count)) {
        *status = hue_fs_windows_error(GetLastError());
        free(wide);
        return NULL;
    }
    return wide;
}
#endif

static File *hue_fs_make_file(const char *path, int32_t buffered, int writing, int32_t *status) {
    if (!*path || (buffered != 0 && buffered != 1)) {
        *status = HUE_FS_INVALID;
        return NULL;
    }
#ifdef _WIN32
    wchar_t *wide = hue_fs_wide_path(path, 0, status);
    if (!wide) return NULL;
    FILE *file = _wfopen(wide, writing ? L"wb" : L"rb");
    int saved = errno;
    free(wide);
#else
    FILE *file = fopen(path, writing ? "wb" : "rb");
    int saved = errno;
#endif
    if (!file) {
        *status = hue_fs_errno(saved);
        return NULL;
    }
    if (!buffered && setvbuf(file, NULL, _IONBF, 0) != 0) {
        fclose(file);
        *status = HUE_FS_IO;
        return NULL;
    }
    File *out = malloc(sizeof(*out));
    if (!out) {
        fclose(file);
        *status = HUE_FS_NO_MEMORY;
        return NULL;
    }
    out->stream = file;
    out->writing = writing;
    *status = HUE_FS_OK;
    return out;
}

void *hue_fs_open(const char *path, int32_t buffered, int32_t *status) {
    return hue_fs_make_file(path, buffered, 0, status);
}

void *hue_fs_create(const char *path, int32_t buffered, int32_t *status) {
    return hue_fs_make_file(path, buffered, 1, status);
}

void hue_fs_close(void *handle) {
    File *file = handle;
    if (file->stream) fclose(file->stream);
    free(file);
}

/* Only the complete-file wrapper uses this before its mandatory Release. */
int32_t hue_fs_finish(void *handle) {
    File *file = handle;
    FILE *stream = file->stream;
    file->stream = NULL;
    return fclose(stream) == 0 ? HUE_FS_OK : hue_fs_errno(errno);
}

uint64_t hue_fs_read(void *handle, uint8_t *out, uint64_t cap, int32_t *status) {
    const File *file = handle;
    if (file->writing) {
        *status = HUE_FS_INVALID;
        return 0;
    }
    *status = HUE_FS_OK;
    if (!cap) return 0;
    FILE *stream = file->stream;
    clearerr(stream);
    const size_t count = fread(out, 1, (size_t)cap, stream);
    if (ferror(stream)) *status = hue_fs_errno(errno);
    else if (feof(stream)) *status = HUE_FS_END;
    return (uint64_t)count;
}

uint64_t hue_fs_write(void *handle, const uint8_t *data, uint64_t len, int32_t *status) {
    const File *file = handle;
    if (!file->writing) {
        *status = HUE_FS_INVALID;
        return 0;
    }
    *status = HUE_FS_OK;
    if (!len) return 0;
    FILE *stream = file->stream;
    clearerr(stream);
    const size_t count = fwrite(data, 1, (size_t)len, stream);
    if (ferror(stream) || count == 0) *status = hue_fs_errno(errno);
    return (uint64_t)count;
}

/* Requested origin is independent of the host's SEEK_* numeric values. */
int32_t hue_fs_seek(void *handle, int64_t offset, int32_t origin) {
    const File *file = handle;
    int whence;
    switch (origin) {
    case 0: whence = SEEK_SET; break;
    case 1: whence = SEEK_CUR; break;
    case 2: whence = SEEK_END; break;
    default: return HUE_FS_INVALID;
    }
#ifdef _WIN32
    const int error = _fseeki64(file->stream, offset, whence);
#else
    const int error = fseeko(file->stream, (off_t)offset, whence);
#endif
    return error == 0 ? HUE_FS_OK : hue_fs_errno(errno);
}

int64_t hue_fs_tell(void *handle, int32_t *status) {
    const File *file = handle;
#ifdef _WIN32
    const int64_t position = _ftelli64(file->stream);
#else
    const int64_t position = (int64_t)ftello(file->stream);
#endif
    *status = position >= 0 ? HUE_FS_OK : hue_fs_errno(errno);
    return position >= 0 ? position : 0;
}

int32_t hue_fs_flush(void *handle) {
    const File *file = handle;
    if (!file->writing) return HUE_FS_OK;
    return fflush(file->stream) == 0 ? HUE_FS_OK : hue_fs_errno(errno);
}

int32_t hue_fs_metadata(void *handle, struct FileMetadata *out) {
    const File *file = handle;
#ifdef _WIN32
    struct _stati64 info;
    const int error = _fstati64(_fileno(file->stream), &info);
#else
    struct stat info;
    const int error = fstat(fileno(file->stream), &info);
#endif
    if (error != 0 || info.st_size < 0) {
        return error != 0 ? hue_fs_errno(errno) : HUE_FS_IO;
    }
    out->bytes = (int64_t)info.st_size;
    out->modified_seconds = (int64_t)info.st_mtime;
#ifdef _WIN32
    const int mode = info.st_mode & _S_IFMT;
    out->kind = mode == _S_IFREG ? 1 : mode == _S_IFDIR ? 2 : 0;
#else
    out->kind = S_ISREG(info.st_mode) ? 1 : S_ISDIR(info.st_mode) ? 2 : 0;
#endif
    return HUE_FS_OK;
}

int64_t hue_fs_size(void *handle, int32_t *status) {
    struct FileMetadata info;
    *status = hue_fs_metadata(handle, &info);
    return *status == HUE_FS_OK ? info.bytes : 0;
}

/* A complete read into a caller-limited buffer. The one-byte probe detects
   a file larger than cap without writing past the output or allocating. */
uint64_t hue_fs_read_all_into(void *handle, uint8_t *out, uint64_t cap, int32_t *status) {
    uint64_t total = 0;
    *status = HUE_FS_OK;
    while (total < cap) {
        const uint64_t count = hue_fs_read(handle, out + total, cap - total, status);
        total += count;
        if (*status == HUE_FS_END) {
            *status = HUE_FS_OK;
            return total;
        }
        if (*status != HUE_FS_OK) return total;
        if (!count) {
            *status = HUE_FS_IO;
            return total;
        }
    }
    uint8_t extra;
    int32_t probe_status;
    const uint64_t count = hue_fs_read(handle, &extra, 1, &probe_status);
    if (count != 0) *status = HUE_FS_LIMIT;
    else if (probe_status != HUE_FS_END) *status = HUE_FS_IO;
    return total;
}

uint64_t hue_fs_write_all_bytes(void *handle, const uint8_t *data, uint64_t len, int32_t *status) {
    uint64_t total = 0;
    *status = HUE_FS_OK;
    while (total < len) {
        total += hue_fs_write(handle, data + total, len - total, status);
        if (*status != HUE_FS_OK) return total;
    }
    return total;
}

void *hue_fs_open_directory(const char *path, int32_t *status) {
    if (!*path) {
        *status = HUE_FS_INVALID;
        return NULL;
    }
    Directory *directory = calloc(1, sizeof(*directory));
    if (!directory) {
        *status = HUE_FS_NO_MEMORY;
        return NULL;
    }
#ifdef _WIN32
    wchar_t *wide = hue_fs_wide_path(path, 2, status);
    if (!wide) {
        free(directory);
        return NULL;
    }
    const DWORD attributes = GetFileAttributesW(wide);
    if (attributes == INVALID_FILE_ATTRIBUTES || !(attributes & FILE_ATTRIBUTE_DIRECTORY)) {
        *status = attributes == INVALID_FILE_ATTRIBUTES
            ? hue_fs_windows_error(GetLastError()) : HUE_FS_INVALID;
        free(wide);
        free(directory);
        return NULL;
    }
    size_t len = wcslen(wide);
    if (wide[len - 1] != L'/' && wide[len - 1] != L'\\') wide[len++] = L'\\';
    wide[len++] = L'*';
    wide[len] = L'\0';
    directory->search = FindFirstFileW(wide, &directory->entry);
    const DWORD error = GetLastError();
    free(wide);
    if (directory->search == INVALID_HANDLE_VALUE && error != ERROR_FILE_NOT_FOUND) {
        *status = hue_fs_windows_error(error);
        free(directory);
        return NULL;
    }
    directory->done = directory->search == INVALID_HANDLE_VALUE;
    directory->pending = !directory->done;
#else
    directory->stream = opendir(path);
    if (!directory->stream) {
        *status = hue_fs_errno(errno);
        free(directory);
        return NULL;
    }
#endif
    *status = HUE_FS_OK;
    return directory;
}

void hue_fs_close_directory(void *handle) {
    Directory *directory = handle;
#ifdef _WIN32
    if (directory->search != INVALID_HANDLE_VALUE) FindClose(directory->search);
#else
    closedir(directory->stream);
#endif
    free(directory);
}

/* Names exclude dot entries and the trailing NUL. A short buffer does not
   consume the entry. Linux preserves byte names. Windows emits UTF-8. */
uint64_t hue_fs_next_entry(void *handle, uint8_t *out, uint64_t cap, int32_t *status) {
    Directory *directory = handle;
#ifdef _WIN32
    for (;;) {
        if (directory->done) {
            *status = HUE_FS_END;
            return 0;
        }
        if (!directory->pending && !FindNextFileW(directory->search, &directory->entry)) {
            const DWORD error = GetLastError();
            directory->done = 1;
            *status = error == ERROR_NO_MORE_FILES ? HUE_FS_END : hue_fs_windows_error(error);
            return 0;
        }
        const wchar_t *name = directory->entry.cFileName;
        directory->pending = 1;
        if (wcscmp(name, L".") == 0 || wcscmp(name, L"..") == 0) {
            directory->pending = 0;
            continue;
        }
        const int chars = (int)wcslen(name);
        const int count = WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, name, chars, NULL, 0, NULL, NULL);
        if (count <= 0) {
            *status = hue_fs_windows_error(GetLastError());
            directory->pending = 0;
            return 0;
        }
        if ((uint64_t)count > cap) {
            *status = HUE_FS_LIMIT;
            return 0;
        }
        if (!WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, name, chars, (char *)out, count, NULL, NULL)) {
            *status = hue_fs_windows_error(GetLastError());
            directory->pending = 0;
            return 0;
        }
        directory->pending = 0;
        *status = HUE_FS_OK;
        return (uint64_t)count;
    }
#else
    for (;;) {
        if (!directory->pending) {
            errno = 0;
            directory->pending = readdir(directory->stream);
            if (!directory->pending) {
                *status = errno == 0 ? HUE_FS_END : hue_fs_errno(errno);
                return 0;
            }
        }
        const char *name = directory->pending->d_name;
        if (strcmp(name, ".") == 0 || strcmp(name, "..") == 0) {
            directory->pending = NULL;
            continue;
        }
        const size_t count = strlen(name);
        if ((uint64_t)count > cap) {
            *status = HUE_FS_LIMIT;
            return 0;
        }
        memcpy(out, name, count);
        directory->pending = NULL;
        *status = HUE_FS_OK;
        return (uint64_t)count;
    }
#endif
}
