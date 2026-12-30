/* Argument snapshot from the generated hosted executable entry point. */
#include <stdint.h>
#include <stddef.h>
#include <string.h>
#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <shellapi.h>
#include <wchar.h>
#endif
enum { OK=0, INVALID_INPUT=2, HOST_FAILURE=6, CAPACITY=7 };
static int count=-1;
#ifdef _WIN32
static wchar_t **arguments;
#else
static char **arguments;
#endif

void hue_process_args_init(int argc, char **argv){
#ifdef _WIN32
    (void)argc;(void)argv;
    if(count>=0)return;
    int n=0;
    wchar_t **wide=CommandLineToArgvW(GetCommandLineW(),&n);
    if(wide){arguments=wide;count=n;}
#else
    if(argc>=0 && argv && count<0){arguments=argv;count=argc;}
#endif
}

uint64_t hue_process_args_count(int32_t *status){
    if(count<0){*status=HOST_FAILURE;return 0;}
    *status=OK;return (uint64_t)count;
}

uint64_t hue_process_args_get(uint64_t index,uint8_t *out,uint64_t cap,int32_t *status){
    if(count<0){*status=HOST_FAILURE;return 0;}
    if(index>=(uint64_t)count){*status=INVALID_INPUT;return 0;}
#ifdef _WIN32
    const wchar_t *arg=arguments[index];
    size_t len=wcslen(arg);
    if(!len){*status=OK;return 0;}
    if(len>INT32_MAX){*status=HOST_FAILURE;return 0;}
    int n=WideCharToMultiByte(CP_UTF8,WC_ERR_INVALID_CHARS,arg,(int)len,NULL,0,NULL,NULL);
    if(n<=0){*status=INVALID_INPUT;return 0;}
    if((uint64_t)n>cap){*status=CAPACITY;return 0;}
    int written=WideCharToMultiByte(CP_UTF8,WC_ERR_INVALID_CHARS,arg,(int)len,(char*)out,n,NULL,NULL);
    if(written!=n){*status=HOST_FAILURE;return 0;}
    *status=OK;return (uint64_t)written;
#else
    const char *arg=arguments[index];
    size_t n=strlen(arg);
    if((uint64_t)n>cap){*status=CAPACITY;return 0;}
    if(n)memcpy(out,arg,n);
    *status=OK;return (uint64_t)n;
#endif
}
