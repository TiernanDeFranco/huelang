/* Borrowed byte buffers and opened resources for std::fs. */
#ifndef _WIN32
#ifdef __linux__
#define _GNU_SOURCE
#elif defined(__APPLE__)
#define _DARWIN_C_SOURCE
#endif
#define _POSIX_C_SOURCE 200809L
#define _FILE_OFFSET_BITS 64
#endif

#include "opaque.h"
#include <errno.h>
#include <fcntl.h>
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
#ifdef __linux__
#include <sys/syscall.h>
#include <linux/fs.h>
#endif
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
    HUE_FS_END = 7,
    HUE_FS_EXISTS = 8, HUE_FS_NOT_EMPTY = 9,
    HUE_FS_UNSUPPORTED = 10, HUE_FS_CROSS_DEVICE = 11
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
    case EEXIST: return HUE_FS_EXISTS;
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
    case ERROR_ALREADY_EXISTS:
    case ERROR_FILE_EXISTS: return HUE_FS_EXISTS;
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

/* Atomic exclusive opening, never a check followed by truncation. */
void *hue_fs_create_new(const char *path, int32_t buffered, int32_t *status) {
    if (!*path || (buffered != 0 && buffered != 1)) {
        *status = HUE_FS_INVALID;
        return NULL;
    }
    File *out = malloc(sizeof(*out));
    if (!out) {
        *status = HUE_FS_NO_MEMORY;
        return NULL;
    }
#ifdef _WIN32
    wchar_t *wide = hue_fs_wide_path(path, 0, status);
    if (!wide) { free(out); return NULL; }
    HANDLE handle = CreateFileW(wide, GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                               NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
    DWORD error = GetLastError();
    free(wide);
    if (handle == INVALID_HANDLE_VALUE) {
        *status = hue_fs_windows_error(error);
        free(out);
        return NULL;
    }
    int fd = _open_osfhandle((intptr_t)handle, _O_BINARY | _O_WRONLY);
    if (fd < 0) {
        *status = hue_fs_errno(errno);
        CloseHandle(handle);
        free(out);
        return NULL;
    }
    FILE *stream = _fdopen(fd, "wb");
    if (!stream) {
        *status = hue_fs_errno(errno);
        _close(fd);
        free(out);
        return NULL;
    }
#else
    int fd = open(path, O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, 0666);
    if (fd < 0) {
        *status = hue_fs_errno(errno);
        free(out);
        return NULL;
    }
    FILE *stream = fdopen(fd, "wb");
    if (!stream) {
        *status = hue_fs_errno(errno);
        close(fd);
        free(out);
        return NULL;
    }
#endif
    if (!buffered && setvbuf(stream, NULL, _IONBF, 0) != 0) {
        fclose(stream);
        *status = HUE_FS_IO;
        free(out);
        return NULL;
    }
    out->stream = stream;
    out->writing = 1;
    *status = HUE_FS_OK;
    return out;
}

/* Convert bounded byte paths to a call-local C string. No interior NUL,
   no truncation, and no heap allocation solely for the terminator. */
#define HUE_PATH_MAX 4096
static int hue_fs_path_bytes(const uint8_t *path,uint64_t len,char *out,int32_t *status){
    if(!len){*status=HUE_FS_INVALID;return 0;}
    if(len>HUE_PATH_MAX){*status=HUE_FS_LIMIT;return 0;}
    if(memchr(path,0,(size_t)len)){*status=HUE_FS_INVALID;return 0;}
    memcpy(out,path,(size_t)len);out[len]=0;return 1;
}
void *hue_fs_open_path(const uint8_t *path,uint64_t len,int32_t mode,int32_t *status){
    char name[HUE_PATH_MAX+1];
    if(!hue_fs_path_bytes(path,len,name,status))return NULL;
    return hue_fs_open(name,mode,status);
}
void *hue_fs_create_path(const uint8_t *path,uint64_t len,int32_t mode,int32_t *status){
    char name[HUE_PATH_MAX+1];
    if(!hue_fs_path_bytes(path,len,name,status))return NULL;
    return hue_fs_create(name,mode,status);
}
void *hue_fs_create_new_path(const uint8_t *path,uint64_t len,int32_t mode,int32_t *status){
    char name[HUE_PATH_MAX+1];
    if(!hue_fs_path_bytes(path,len,name,status))return NULL;
    return hue_fs_create_new(name,mode,status);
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

/* Consume at most cap bytes, with no lookahead past the requested extent. */
uint64_t hue_fs_read_exact(void *handle, uint8_t *out, uint64_t cap, int32_t *status) {
    const File *file = handle;
    *status = HUE_FS_OK;
    if (file->writing) { *status = HUE_FS_INVALID; return 0; }
    uint64_t total = 0;
    while (total < cap) {
        const uint64_t count = hue_fs_read(handle, out + total, cap - total, status);
        total += count;
        if (*status == HUE_FS_END && total == cap) *status = HUE_FS_OK;
        if (*status != HUE_FS_OK) return total;
        if (!count) { *status = HUE_FS_IO; return total; }
    }
    return total;
}

/* Consume through the first delimiter, inclusive, or stop at capacity/EOF.
   Do not probe beyond the supplied buffer: the next read resumes exactly there. */
uint64_t hue_fs_read_until(void *handle, uint8_t delimiter, uint8_t *out, uint64_t cap, int32_t *status) {
    const File *file = handle;
    *status = HUE_FS_OK;
    if (file->writing) { *status = HUE_FS_INVALID; return 0; }
    if (!cap) { *status = HUE_FS_LIMIT; return 0; }
    FILE *stream = file->stream;
    clearerr(stream);
    uint64_t total = 0;
    while (total < cap) {
        const int byte = fgetc(stream);
        if (byte == EOF) {
            *status = ferror(stream) ? hue_fs_errno(errno) : HUE_FS_END;
            return total;
        }
        out[total++] = (uint8_t)byte;
        if ((uint8_t)byte == delimiter) return total;
    }
    *status = HUE_FS_LIMIT;
    return total;
}

uint64_t hue_fs_write_all_bytes(void *handle, const uint8_t *data, uint64_t len, int32_t *status) {
    const File *file = handle;
    uint64_t total = 0;
    *status = HUE_FS_OK;
    if (!file->writing) { *status = HUE_FS_INVALID; return 0; }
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

/* Path-level operations, never recursive. Only the explicitly named
   directory or file is affected by mutating calls. */
#ifdef _WIN32
static int32_t hue_fs_path_error(DWORD error){
    switch(error){
    case ERROR_ALREADY_EXISTS:case ERROR_FILE_EXISTS:return HUE_FS_EXISTS;
    case ERROR_DIR_NOT_EMPTY:return HUE_FS_NOT_EMPTY;
    case ERROR_NOT_SAME_DEVICE:return HUE_FS_CROSS_DEVICE;
    case ERROR_NOT_SUPPORTED:return HUE_FS_UNSUPPORTED;
    case ERROR_DIRECTORY:return HUE_FS_INVALID;
    default:return hue_fs_windows_error(error);
    }
}
#else
static int32_t hue_fs_path_error(int error){
    switch(error){
    case EEXIST:return HUE_FS_EXISTS;
    case ENOTEMPTY:return HUE_FS_NOT_EMPTY;
    case EXDEV:return HUE_FS_CROSS_DEVICE;
    case ENOSYS:return HUE_FS_UNSUPPORTED;
#ifdef EOPNOTSUPP
    case EOPNOTSUPP:return HUE_FS_UNSUPPORTED;
#endif
    case EISDIR:return HUE_FS_INVALID;
    default:return hue_fs_errno(error);
    }
}
#endif

int32_t hue_fs_path_metadata(const char *path,struct FileMetadata *out){
    memset(out,0,sizeof(*out));
#ifdef _WIN32
    int32_t status=0;
    wchar_t *wide=hue_fs_wide_path(path,0,&status);
    if(!wide)return status;
    struct _stati64 info;
    int rc=_wstati64(wide,&info);int error=errno;free(wide);
    if(rc!=0)return hue_fs_errno(error);
    const int mode=info.st_mode&_S_IFMT;
    out->kind=mode==_S_IFREG?1:mode==_S_IFDIR?2:0;
#else
    struct stat info;
    if(stat(path,&info)!=0)return hue_fs_path_error(errno);
    out->kind=S_ISREG(info.st_mode)?1:S_ISDIR(info.st_mode)?2:0;
#endif
    if(info.st_size<0){memset(out,0,sizeof(*out));return HUE_FS_IO;}
    out->bytes=(int64_t)info.st_size;
    out->modified_seconds=(int64_t)info.st_mtime;
    return HUE_FS_OK;
}
int32_t hue_fs_create_directory(const char *path){
#ifdef _WIN32
    int32_t status=0;wchar_t *wide=hue_fs_wide_path(path,0,&status);
    if(!wide)return status;
    BOOL result=CreateDirectoryW(wide,NULL);
    DWORD error=GetLastError();free(wide);
    return result?HUE_FS_OK:hue_fs_path_error(error);
#else
    return mkdir(path,0777)==0?HUE_FS_OK:hue_fs_path_error(errno);
#endif
}
int32_t hue_fs_remove_empty_directory(const char *path){
#ifdef _WIN32
    int32_t status=0;wchar_t *wide=hue_fs_wide_path(path,0,&status);
    if(!wide)return status;
    BOOL result=RemoveDirectoryW(wide);
    DWORD error=GetLastError();free(wide);
    return result?HUE_FS_OK:hue_fs_path_error(error);
#else
    if(rmdir(path)==0)return HUE_FS_OK;
    if(errno==EEXIST)return HUE_FS_NOT_EMPTY;
    return hue_fs_path_error(errno);
#endif
}
int32_t hue_fs_remove_file(const char *path){
#ifdef _WIN32
    int32_t status=0;wchar_t *wide=hue_fs_wide_path(path,0,&status);
    if(!wide)return status;
    BOOL result=DeleteFileW(wide);
    DWORD error=GetLastError();free(wide);
    return result?HUE_FS_OK:hue_fs_path_error(error);
#else
    return unlink(path)==0?HUE_FS_OK:hue_fs_path_error(errno);
#endif
}

/* Rename exactly the named path. No cross-volume copy/delete fallback and
   no check-then-rename race for the no-replace policy. */
static int32_t hue_fs_rename(const char *source,const char *destination,int replace){
    if(!*source || !*destination)return HUE_FS_INVALID;
#ifdef _WIN32
    int32_t status=0;
    wchar_t *from=hue_fs_wide_path(source,0,&status);
    if(!from)return status;
    wchar_t *to=hue_fs_wide_path(destination,0,&status);
    if(!to){free(from);return status;}
    BOOL result=MoveFileExW(from,to,replace?MOVEFILE_REPLACE_EXISTING:0);
    DWORD error=GetLastError();free(to);free(from);
    return result?HUE_FS_OK:hue_fs_path_error(error);
#else
    if(replace)return rename(source,destination)==0?HUE_FS_OK:hue_fs_path_error(errno);
#if defined(__linux__) && defined(SYS_renameat2) && defined(RENAME_NOREPLACE)
    return syscall(SYS_renameat2,AT_FDCWD,source,AT_FDCWD,destination,RENAME_NOREPLACE)==0?HUE_FS_OK:hue_fs_path_error(errno);
#elif defined(__APPLE__) && defined(RENAME_EXCL)
    return renamex_np(source,destination,RENAME_EXCL)==0?HUE_FS_OK:hue_fs_path_error(errno);
#else
    return HUE_FS_UNSUPPORTED;
#endif
#endif
}
int32_t hue_fs_rename_no_replace(const char *source,const char *destination){return hue_fs_rename(source,destination,0);}
int32_t hue_fs_rename_replace(const char *source,const char *destination){return hue_fs_rename(source,destination,1);}

/* The dynamic path variants use the same host policies as CStr operations.
   Validate both rename names before the OS can observe either. */
void *hue_fs_open_directory_path(const uint8_t *path,uint64_t len,int32_t *status){
    char name[HUE_PATH_MAX+1];
    if(!hue_fs_path_bytes(path,len,name,status))return NULL;
    return hue_fs_open_directory(name,status);
}
int32_t hue_fs_path_metadata_bytes(const uint8_t *path,uint64_t len,struct FileMetadata *out){
    char name[HUE_PATH_MAX+1];int32_t status=0;
    memset(out,0,sizeof(*out));
    if(!hue_fs_path_bytes(path,len,name,&status))return status;
    return hue_fs_path_metadata(name,out);
}
int32_t hue_fs_create_directory_path(const uint8_t *path,uint64_t len){
    char name[HUE_PATH_MAX+1];int32_t status=0;
    if(!hue_fs_path_bytes(path,len,name,&status))return status;
    return hue_fs_create_directory(name);
}
int32_t hue_fs_remove_empty_directory_path(const uint8_t *path,uint64_t len){
    char name[HUE_PATH_MAX+1];int32_t status=0;
    if(!hue_fs_path_bytes(path,len,name,&status))return status;
    return hue_fs_remove_empty_directory(name);
}
int32_t hue_fs_remove_file_path(const uint8_t *path,uint64_t len){
    char name[HUE_PATH_MAX+1];int32_t status=0;
    if(!hue_fs_path_bytes(path,len,name,&status))return status;
    return hue_fs_remove_file(name);
}
static int32_t hue_fs_rename_paths(const uint8_t *src,uint64_t slen,const uint8_t *dst,uint64_t dlen,int replace){
    char source[HUE_PATH_MAX+1],destination[HUE_PATH_MAX+1];int32_t status=0;
    if(!hue_fs_path_bytes(src,slen,source,&status)||!hue_fs_path_bytes(dst,dlen,destination,&status))return status;
    return hue_fs_rename(source,destination,replace);
}
int32_t hue_fs_rename_no_replace_path(const uint8_t *src,uint64_t slen,const uint8_t *dst,uint64_t dlen){return hue_fs_rename_paths(src,slen,dst,dlen,0);}
int32_t hue_fs_rename_replace_path(const uint8_t *src,uint64_t slen,const uint8_t *dst,uint64_t dlen){return hue_fs_rename_paths(src,slen,dst,dlen,1);}
