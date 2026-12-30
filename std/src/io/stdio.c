/* Raw hosted standard streams, with no stdio buffering or global mode change. */
#ifndef _WIN32
#define _POSIX_C_SOURCE 200809L
#endif
#include <stdint.h>
#include <stddef.h>
#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#else
#include <unistd.h>
#include <errno.h>
#endif
enum {OK=0,END=1,UNAVAILABLE=2,IO_ERROR=3,WOULD_BLOCK=4};
#define CHUNK 1048576u

uint64_t hue_stdio_read(uint8_t *out,uint64_t cap,int32_t *status){
    *status=OK;
    if(!cap)return 0;
    size_t request=(size_t)(cap>CHUNK?CHUNK:cap);
#ifdef _WIN32
    HANDLE input=GetStdHandle(STD_INPUT_HANDLE);
    if(!input||input==INVALID_HANDLE_VALUE){*status=UNAVAILABLE;return 0;}
    DWORD got=0;
    if(!ReadFile(input,out,(DWORD)request,&got,NULL)){
        DWORD error=GetLastError();
        if(error==ERROR_MORE_DATA&&got)return got;
        if(error==ERROR_BROKEN_PIPE||error==ERROR_HANDLE_EOF){*status=END;return 0;}
        if(error==ERROR_INVALID_HANDLE){*status=UNAVAILABLE;return 0;}
        if(error==ERROR_NO_DATA){*status=WOULD_BLOCK;return 0;}
        *status=IO_ERROR;return 0;
    }
#else
    ssize_t got;
    do{got=read(STDIN_FILENO,out,request);}while(got<0&&errno==EINTR);
    if(got<0){
        *status=errno==EBADF?UNAVAILABLE:(errno==EAGAIN||errno==EWOULDBLOCK?WOULD_BLOCK:IO_ERROR);
        return 0;
    }
#endif
    if(!got)*status=END;
    return (uint64_t)got;
}
static uint64_t output_bytes(const uint8_t *data,uint64_t len,int32_t *status,int error_stream){
    *status=OK;
    if(!len)return 0;
#ifdef _WIN32
    HANDLE output=GetStdHandle(error_stream?STD_ERROR_HANDLE:STD_OUTPUT_HANDLE);
    if(!output||output==INVALID_HANDLE_VALUE){*status=UNAVAILABLE;return 0;}
#else
    int output=error_stream?STDERR_FILENO:STDOUT_FILENO;
#endif
    uint64_t count=0;
    while(count<len){
        uint64_t remaining=len-count;
        size_t request=(size_t)(remaining>CHUNK?CHUNK:remaining);
#ifdef _WIN32
        DWORD written=0;
        if(!WriteFile(output,data+count,(DWORD)request,&written,NULL)){
            DWORD error=GetLastError();
            *status=error==ERROR_INVALID_HANDLE?UNAVAILABLE:(error==ERROR_NO_DATA?WOULD_BLOCK:IO_ERROR);
            return count;
        }
#else
        ssize_t written;
        do{written=write(output,data+count,request);}while(written<0&&errno==EINTR);
        if(written<0){
            *status=errno==EBADF?UNAVAILABLE:(errno==EAGAIN||errno==EWOULDBLOCK?WOULD_BLOCK:IO_ERROR);
            return count;
        }
#endif
        if(!written){*status=IO_ERROR;return count;}
        count+=(uint64_t)written;
    }
    return count;
}
uint64_t hue_stdio_write(const uint8_t *data,uint64_t len,int32_t *status){
    return output_bytes(data,len,status,0);
}
uint64_t hue_stdio_write_error(const uint8_t *data,uint64_t len,int32_t *status){
    return output_bytes(data,len,status,1);
}

/* Text is separate from raw bytes. A Windows console consumes UTF-16,
 * while redirection and POSIX streams keep exactly the original UTF-8. */
static uint64_t output_utf8(const uint8_t *data,uint64_t len,int32_t *status,int error_stream){
#ifdef _WIN32
    *status=OK;
    if(!len)return 0;
    HANDLE out=GetStdHandle(error_stream?STD_ERROR_HANDLE:STD_OUTPUT_HANDLE);
    if(!out||out==INVALID_HANDLE_VALUE){*status=UNAVAILABLE;return 0;}
    DWORD mode;
    if(GetConsoleMode(out,&mode)){
        uint64_t count=0;
        WCHAR wide[256];
        while(count<len){
            uint64_t remaining=len-count;
            int take=(int)(remaining>256?256:remaining);
            /* Leave a trailing partial scalar for the next chunk. */
            if((uint64_t)take<remaining){
                while(take>0 && (data[count+(uint64_t)take]&0xc0u)==0x80u)--take;
            }
            if(!take){*status=IO_ERROR;return count;}
            int units=MultiByteToWideChar(CP_UTF8,MB_ERR_INVALID_CHARS,
                (const char *)(data+count),take,wide,256);
            if(!units){*status=IO_ERROR;return count;}
            DWORD written=0;
            if(!WriteConsoleW(out,wide,(DWORD)units,&written,NULL)){
                DWORD error=GetLastError();
                *status=error==ERROR_INVALID_HANDLE?UNAVAILABLE:(error==ERROR_NO_DATA?WOULD_BLOCK:IO_ERROR);
                return count;
            }
            if(written!=(DWORD)units){
                /* Report only complete UTF-8 scalars when a console reports
                 * partial progress. Do not retry half a surrogate pair. */
                if(written>(DWORD)units){*status=IO_ERROR;return count;}
                if(written && wide[written-1]>=0xd800u && wide[written-1]<=0xdbffu)--written;
                if(written){
                    int consumed=WideCharToMultiByte(CP_UTF8,WC_ERR_INVALID_CHARS,wide,(int)written,NULL,0,NULL,NULL);
                    if(consumed>0 && consumed<=take)count+=(uint64_t)consumed;
                }
                *status=IO_ERROR;
                return count;
            }
            count+=(uint64_t)take;
        }
        return count;
    }
#endif
    return output_bytes(data,len,status,error_stream);
}
uint64_t hue_stdio_write_utf8(const uint8_t *data,uint64_t len,int32_t *status){
    return output_utf8(data,len,status,0);
}
uint64_t hue_stdio_write_error_utf8(const uint8_t *data,uint64_t len,int32_t *status){
    return output_utf8(data,len,status,1);
}
