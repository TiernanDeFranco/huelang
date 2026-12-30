/* Explicit process environment/cwd copy boundary, no process-global writes. */
#ifndef _WIN32
#define _POSIX_C_SOURCE 200809L
#endif
#include <stdint.h>
#include <stddef.h>
#include <stdlib.h>
#include <string.h>
#include <errno.h>
#include <limits.h>
#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <wchar.h>
#else
#include <unistd.h>
#endif
enum { OK=0, INVALID=2, NO_MEMORY=3, NOT_FOUND=4, PERMISSION=5, HOST_FAILURE=6, LIMIT=7 };
#define MAX_SNAPSHOT (1048576u)
_Static_assert(sizeof(size_t)==sizeof(uint64_t),"environment uses x64 ABI");

static uint64_t copy_bytes(const char *text,size_t n,uint8_t *out,uint64_t cap,int32_t *status) {
    if(n>cap){*status=LIMIT;return 0;}
    if(n)memcpy(out,text,n);
    *status=OK;return n;
}

#ifdef _WIN32
static int32_t host_error(DWORD e){
    switch(e){
    case ERROR_ENVVAR_NOT_FOUND:case ERROR_FILE_NOT_FOUND:case ERROR_PATH_NOT_FOUND:return NOT_FOUND;
    case ERROR_ACCESS_DENIED:return PERMISSION;
    case ERROR_NOT_ENOUGH_MEMORY:case ERROR_OUTOFMEMORY:return NO_MEMORY;
    case ERROR_INVALID_PARAMETER:case ERROR_NO_UNICODE_TRANSLATION:return INVALID;
    default:return HOST_FAILURE;
    }
}
static wchar_t *wide_name(const char *name,int32_t *status){
    int n=MultiByteToWideChar(CP_UTF8,MB_ERR_INVALID_CHARS,name,-1,NULL,0);
    if(n<=0){*status=host_error(GetLastError());return NULL;}
    if((unsigned)n>MAX_SNAPSHOT){*status=LIMIT;return NULL;}
    wchar_t *wide=malloc((size_t)n*sizeof(*wide));
    if(!wide){*status=NO_MEMORY;return NULL;}
    if(!MultiByteToWideChar(CP_UTF8,MB_ERR_INVALID_CHARS,name,-1,wide,n)){
        *status=host_error(GetLastError());free(wide);return NULL;
    }
    return wide;
}
static uint64_t copy_wide(const wchar_t *wide,DWORD length,uint8_t *out,uint64_t cap,int32_t *status){
    if(!length){*status=OK;return 0;}
    if(length>INT_MAX){*status=LIMIT;return 0;}
    int bytes=WideCharToMultiByte(CP_UTF8,WC_ERR_INVALID_CHARS,wide,(int)length,NULL,0,NULL,NULL);
    if(bytes<=0){*status=host_error(GetLastError());return 0;}
    if((uint64_t)bytes>cap){*status=LIMIT;return 0;}
    /* Stage conversion so even a conversion failure won't touch the caller. */
    char *tmp=malloc((size_t)bytes);
    if(!tmp){*status=NO_MEMORY;return 0;}
    int actual=WideCharToMultiByte(CP_UTF8,WC_ERR_INVALID_CHARS,wide,(int)length,tmp,bytes,NULL,NULL);
    if(actual!=bytes){*status=host_error(GetLastError());free(tmp);return 0;}
    uint64_t copied=copy_bytes(tmp,(size_t)bytes,out,cap,status);
    free(tmp);return copied;
}
#else
static int32_t host_error(int e){
    switch(e){
    case ENOENT:case ENOTDIR:return NOT_FOUND;
    case EACCES:case EPERM:return PERMISSION;
    case ENOMEM:return NO_MEMORY;
    case EINVAL:return INVALID;
    case ERANGE:case ENAMETOOLONG:return LIMIT;
    default:return HOST_FAILURE;
    }
}
#endif

uint64_t hue_environment_get(const char *name,uint8_t *out,uint64_t cap,int32_t *status){
    if(!name[0] || strchr(name,'=')){*status=INVALID;return 0;}
#ifdef _WIN32
    wchar_t *key=wide_name(name,status);
    if(!key)return 0;
    SetLastError(ERROR_SUCCESS);
    DWORD required=GetEnvironmentVariableW(key,NULL,0);
    DWORD err=GetLastError();
    if(!required){free(key);*status=err==ERROR_SUCCESS?OK:host_error(err);return 0;}
    if(required>MAX_SNAPSHOT){free(key);*status=LIMIT;return 0;}
    wchar_t *value=malloc((size_t)required*sizeof(*value));
    if(!value){free(key);*status=NO_MEMORY;return 0;}
    SetLastError(ERROR_SUCCESS);
    DWORD length=GetEnvironmentVariableW(key,value,required);
    err=GetLastError();free(key);
    if(!length && err!=ERROR_SUCCESS){free(value);*status=host_error(err);return 0;}
    if(length>=required){free(value);*status=HOST_FAILURE;return 0;}
    uint64_t copied=copy_wide(value,length,out,cap,status);
    free(value);return copied;
#else
    const char *value=getenv(name);
    if(!value){*status=NOT_FOUND;return 0;}
    size_t n=strnlen(value,MAX_SNAPSHOT+1);
    if(n>MAX_SNAPSHOT){*status=LIMIT;return 0;}
    return copy_bytes(value,n,out,cap,status);
#endif
}
uint64_t hue_environment_cwd(uint8_t *out,uint64_t cap,int32_t *status){
#ifdef _WIN32
    DWORD required=GetCurrentDirectoryW(0,NULL);
    if(!required){*status=host_error(GetLastError());return 0;}
    if(required>MAX_SNAPSHOT){*status=LIMIT;return 0;}
    wchar_t *value=malloc((size_t)required*sizeof(*value));
    if(!value){*status=NO_MEMORY;return 0;}
    DWORD length=GetCurrentDirectoryW(required,value);
    if(!length){*status=host_error(GetLastError());free(value);return 0;}
    if(length>=required){free(value);*status=HOST_FAILURE;return 0;}
    uint64_t copied=copy_wide(value,length,out,cap,status);
    free(value);return copied;
#else
    size_t n=256;
    while(n<=MAX_SNAPSHOT){
        char *buf=malloc(n);
        if(!buf){*status=NO_MEMORY;return 0;}
        if(getcwd(buf,n)){
            uint64_t copied=copy_bytes(buf,strlen(buf),out,cap,status);
            free(buf);return copied;
        }
        int error=errno;free(buf);
        if(error!=ERANGE){*status=host_error(error);return 0;}
        n*=2;
    }
    *status=LIMIT;return 0;
#endif
}
