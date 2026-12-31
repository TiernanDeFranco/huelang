#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stdint.h>
#include <string.h>
#include <assert.h>

static int is_console;
static DWORD console_limit,raw_limit;
static unsigned console_calls,raw_calls,fail_raw_call;
static DWORD last_stream;
static WCHAR wide_log[1024];
static unsigned char raw_log[1024];
static size_t wide_count,raw_count;

static HANDLE mock_GetStdHandle(DWORD n){last_stream=n;return (HANDLE)(uintptr_t)1;}
static BOOL mock_GetConsoleMode(HANDLE h,LPDWORD mode){(void)h;*mode=0;return is_console!=0;}
static BOOL mock_WriteConsoleW(HANDLE h,const VOID *data,DWORD count,LPDWORD written,LPVOID spare){
    (void)h;(void)spare;++console_calls;
    DWORD take=count<console_limit?count:console_limit;
    assert(wide_count+take<=1024);
    memcpy(wide_log+wide_count,data,take*sizeof(WCHAR));wide_count+=take;*written=take;return TRUE;
}
static BOOL mock_WriteFile(HANDLE h,LPCVOID data,DWORD count,LPDWORD written,LPOVERLAPPED overlap){
    (void)h;(void)overlap;++raw_calls;
    if(fail_raw_call==raw_calls){SetLastError(ERROR_NO_DATA);*written=0;return FALSE;}
    DWORD take=count<raw_limit?count:raw_limit;
    assert(raw_count+take<=1024);
    memcpy(raw_log+raw_count,data,take);raw_count+=take;*written=take;return TRUE;
}
static BOOL mock_ReadFile(HANDLE h,LPVOID data,DWORD count,LPDWORD got,LPOVERLAPPED overlap){
    (void)h;(void)data;(void)count;(void)overlap;*got=0;SetLastError(ERROR_BROKEN_PIPE);return FALSE;
}
#define GetStdHandle mock_GetStdHandle
#define GetConsoleMode mock_GetConsoleMode
#define WriteConsoleW mock_WriteConsoleW
#define WriteFile mock_WriteFile
#define ReadFile mock_ReadFile
#include "stdio.c"
#undef GetStdHandle
#undef GetConsoleMode
#undef WriteConsoleW
#undef WriteFile
#undef ReadFile
static void reset(int console){
    is_console=console;console_limit=1024;raw_limit=1024;console_calls=0;raw_calls=0;fail_raw_call=0;
    wide_count=0;raw_count=0;last_stream=0;
}
int main(void){
    const uint8_t text[]={65,0xf0,0x9f,0x99,0x82,66};
    int32_t status=-1;
    reset(1);
    assert(hue_stdio_write_utf8(text,sizeof(text),&status)==sizeof(text)&&status==OK);
    assert(last_stream==STD_OUTPUT_HANDLE&&console_calls==1&&wide_count==4);
    assert(wide_log[0]==65&&wide_log[1]==0xd83d&&wide_log[2]==0xde42&&wide_log[3]==66);
    reset(1);console_limit=2;
    assert(hue_stdio_write_error_utf8(text,sizeof(text),&status)==1&&status==IO_ERROR);
    assert(last_stream==STD_ERROR_HANDLE&&console_calls==1&&wide_count==2&&wide_log[1]==0xd83d);
    reset(1);const uint8_t invalid[]={0xff};
    assert(hue_stdio_write_utf8(invalid,1,&status)==0&&status==IO_ERROR&&console_calls==0);
    reset(1);uint8_t boundary[259];memset(boundary,65,254);memcpy(boundary+254,text+1,4);boundary[258]=66;
    assert(hue_stdio_write_utf8(boundary,sizeof(boundary),&status)==sizeof(boundary)&&status==OK);
    assert(console_calls==2&&wide_count==257&&wide_log[254]==0xd83d&&wide_log[255]==0xde42&&wide_log[256]==66);
    reset(0);raw_limit=1;
    const uint8_t raw[]={0,255,10};
    assert(hue_stdio_write_error_utf8(raw,3,&status)==3&&status==OK);
    assert(last_stream==STD_ERROR_HANDLE&&raw_calls==3&&raw_count==3&&!memcmp(raw_log,raw,3));
    reset(0);raw_limit=1;fail_raw_call=2;
    assert(hue_stdio_write(raw,3,&status)==1&&status==WOULD_BLOCK&&raw_count==1&&raw_calls==2);
    reset(1);assert(hue_stdio_write_utf8(invalid,0,&status)==0&&status==OK&&console_calls==0&&last_stream==0);
    uint8_t out[1]={99};assert(hue_stdio_read(out,1,&status)==0&&status==END&&out[0]==99);
    return 0;
}
