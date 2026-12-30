/* Explicit native process creation without shell interpretation. */
#ifndef _WIN32
#ifdef __linux__
#define _GNU_SOURCE
#endif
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
#include <spawn.h>
#include <fcntl.h>
#include <unistd.h>
#include <sys/wait.h>
extern char **environ;
#endif

enum { OK,RUNNING,INVALID_INPUT,NO_MEMORY,NOT_FOUND,PERMISSION_DENIED,HOST_FAILURE,OUTPUT_LIMIT };
enum { EXITED,SIGNALED };
typedef struct { uint32_t kind,code; } ExitStatus;
typedef struct {
#ifdef _WIN32
    HANDLE process;
#else
    pid_t pid;
#endif
    int done;
    ExitStatus exit;
} Child;
_Static_assert(sizeof(ExitStatus)==8,"process exit ABI");

/* Bound temporary allocation and reject ambiguous (unterminated) lists. */
static int validate_args(const uint8_t *args,uint64_t len,size_t *count) {
    if(len>1048576 || (len && args[len-1]!=0)) return 0;
    size_t n=0;
    for(uint64_t i=0;i<len;i++) if(!args[i] && ++n>4096) return 0;
    *count=n;
    return 1;
}

#ifdef _WIN32
static int32_t error_status(DWORD err) {
    switch(err){
    case ERROR_FILE_NOT_FOUND: case ERROR_PATH_NOT_FOUND: return NOT_FOUND;
    case ERROR_ACCESS_DENIED: return PERMISSION_DENIED;
    case ERROR_NOT_ENOUGH_MEMORY: case ERROR_OUTOFMEMORY: return NO_MEMORY;
    case ERROR_INVALID_PARAMETER: case ERROR_BAD_EXE_FORMAT: case ERROR_NO_UNICODE_TRANSLATION:
        return INVALID_INPUT;
    default:return HOST_FAILURE;
    }
}
static wchar_t *wide_utf8(const char *in,int32_t *status) {
    int n=MultiByteToWideChar(CP_UTF8,MB_ERR_INVALID_CHARS,in,-1,NULL,0);
    if(n<=0){*status=error_status(GetLastError());return NULL;}
    wchar_t *out=malloc((size_t)n*sizeof(*out));
    if(!out){*status=NO_MEMORY;return NULL;}
    if(!MultiByteToWideChar(CP_UTF8,MB_ERR_INVALID_CHARS,in,-1,out,n)){
        *status=error_status(GetLastError());free(out);return NULL;
    }
    return out;
}
/* Quote each logical argv element for the Windows CRT: double backslashes
 * before a closing quote, and double + escape them before literal quotes. */
#define CMD_CAP 32767u
static int put(wchar_t *cmd,size_t *at,wchar_t ch){
    if(*at>=CMD_CAP-1)return 0;
    cmd[(*at)++]=ch;return 1;
}
static int put_slashes(wchar_t *cmd,size_t *at,size_t n){
    while(n--)if(!put(cmd,at,L'\\'))return 0;
    return 1;
}
static int quote(wchar_t *cmd,size_t *at,const wchar_t *arg){
    if(*at && !put(cmd,at,L' '))return 0;
    if(!put(cmd,at,L'"'))return 0;
    while(*arg){
        size_t n=0;while(*arg==L'\\'){n++;arg++;}
        if(!*arg){if(!put_slashes(cmd,at,n*2))return 0;break;}
        if(*arg==L'"'){if(!put_slashes(cmd,at,n*2+1))return 0;}
        else if(!put_slashes(cmd,at,n))return 0;
        if(!put(cmd,at,*arg++))return 0;
    }
    return put(cmd,at,L'"');
}
#else
static int32_t error_status(int err){
    switch(err){
    case ENOENT:case ENOTDIR:return NOT_FOUND;
    case EACCES:case EPERM:return PERMISSION_DENIED;
    case ENOMEM:return NO_MEMORY;
    case EINVAL:case E2BIG:case ENOEXEC:return INVALID_INPUT;
    default:return HOST_FAILURE;
    }
}
#endif

typedef struct {
#ifdef _WIN32
    HANDLE reader, writer, input;
#else
    int reader, writer, input;
#endif
} CapturePipe;

static void *spawn_impl(const char *exe,const uint8_t *args,uint64_t len,int32_t *status,CapturePipe *pipe){

    size_t count=0;
    if(!exe[0] || !validate_args(args,len,&count)){*status=INVALID_INPUT;return NULL;}
    Child *child=calloc(1,sizeof(*child));
    if(!child){*status=NO_MEMORY;return NULL;}
#ifdef _WIN32
    // Require a pathname, not a PATH search.
    if(!strchr(exe,'\\') && !strchr(exe,'/')){free(child);*status=INVALID_INPUT;return NULL;}
    wchar_t *path=wide_utf8(exe,status);
    if(!path){free(child);return NULL;}
    wchar_t *cmd=malloc(CMD_CAP*sizeof(*cmd));size_t used=0;
    if(!cmd){free(path);free(child);*status=NO_MEMORY;return NULL;}
    int valid=quote(cmd,&used,path);
    if(!valid)*status=INVALID_INPUT;
    for(size_t pos=0;valid && pos<(size_t)len;pos+=strlen((const char*)args+pos)+1){
        wchar_t *arg=wide_utf8((const char*)args+pos,status);
        if(!arg){valid=0;break;}
        valid=quote(cmd,&used,arg);free(arg);
        if(!valid)*status=INVALID_INPUT;
    }
    if(!valid){free(cmd);free(path);free(child);return NULL;}
    cmd[used]=0;
    STARTUPINFOEXW si;PROCESS_INFORMATION pi;
    memset(&si,0,sizeof(si));si.StartupInfo.cb=sizeof(STARTUPINFOW);memset(&pi,0,sizeof(pi));
    DWORD flags=0;
    if(pipe){
        SIZE_T bytes=0;
        InitializeProcThreadAttributeList(NULL,1,0,&bytes);
        si.lpAttributeList=malloc(bytes);
        if(!si.lpAttributeList){free(cmd);free(path);free(child);*status=NO_MEMORY;return NULL;}
        if(!InitializeProcThreadAttributeList(si.lpAttributeList,1,0,&bytes)){
            *status=error_status(GetLastError());free(si.lpAttributeList);free(cmd);free(path);free(child);return NULL;
        }
        HANDLE allowed[2]={pipe->writer,pipe->input};
        if(!UpdateProcThreadAttribute(si.lpAttributeList,0,PROC_THREAD_ATTRIBUTE_HANDLE_LIST,allowed,sizeof(allowed),NULL,NULL)){
            *status=error_status(GetLastError());DeleteProcThreadAttributeList(si.lpAttributeList);free(si.lpAttributeList);free(cmd);free(path);free(child);return NULL;
        }
        flags=EXTENDED_STARTUPINFO_PRESENT;
        si.StartupInfo.cb=sizeof(si);
        si.StartupInfo.dwFlags=STARTF_USESTDHANDLES;
        si.StartupInfo.hStdInput=pipe->input;
        si.StartupInfo.hStdOutput=pipe->writer;
        si.StartupInfo.hStdError=pipe->writer;
    }
    BOOL ok=CreateProcessW(path,cmd,NULL,NULL,pipe!=NULL,flags,NULL,NULL,&si.StartupInfo,&pi);
    if(!ok)*status=error_status(GetLastError());
    if(pipe){DeleteProcThreadAttributeList(si.lpAttributeList);free(si.lpAttributeList);}
    free(cmd);free(path);
    if(!ok){free(child);return NULL;}
    CloseHandle(pi.hThread);child->process=pi.hProcess;
#else
    if(!strchr(exe,'/')){free(child);*status=INVALID_INPUT;return NULL;}
    char **argv=calloc(count+2,sizeof(*argv));
    if(!argv){free(child);*status=NO_MEMORY;return NULL;}
    argv[0]=(char*)exe;
    for(size_t pos=0,i=1;pos<(size_t)len;i++,pos+=strlen((const char*)args+pos)+1)
        argv[i]=(char*)args+pos;
    int err;
    if(pipe){
        posix_spawn_file_actions_t actions;
        err=posix_spawn_file_actions_init(&actions);
        if(!err){
            err=posix_spawn_file_actions_adddup2(&actions,pipe->input,STDIN_FILENO);
            if(!err)err=posix_spawn_file_actions_adddup2(&actions,pipe->writer,STDOUT_FILENO);
            if(!err)err=posix_spawn_file_actions_adddup2(&actions,pipe->writer,STDERR_FILENO);
            if(!err)err=posix_spawn_file_actions_addclose(&actions,pipe->reader);
            if(!err)err=posix_spawn_file_actions_addclose(&actions,pipe->writer);
            if(!err)err=posix_spawn_file_actions_addclose(&actions,pipe->input);
            if(!err)err=posix_spawn(&child->pid,exe,&actions,NULL,argv,environ);
            posix_spawn_file_actions_destroy(&actions);
        }
    }else err=posix_spawn(&child->pid,exe,NULL,NULL,argv,environ);
    free(argv);
    if(err){free(child);*status=error_status(err);return NULL;}
#endif
    *status=OK;return child;
}

void *hue_process_spawn(const char *exe,const uint8_t *args,uint64_t len,int32_t *status){
    return spawn_impl(exe,args,len,status,NULL);
}

static int32_t observe(Child *child,ExitStatus *out,int wait){
    out->kind=0;out->code=0;
    if(!child->done){
#ifdef _WIN32
        DWORD rc=WaitForSingleObject(child->process,wait?INFINITE:0);
        if(rc==WAIT_TIMEOUT)return RUNNING;
        if(rc!=WAIT_OBJECT_0)return HOST_FAILURE;
        DWORD code;
        if(!GetExitCodeProcess(child->process,&code))return HOST_FAILURE;
        child->exit.kind=EXITED;child->exit.code=(uint32_t)code;
#else
        int status;pid_t result;
        do{result=waitpid(child->pid,&status,wait?0:WNOHANG);}while(result<0 && errno==EINTR);
        if(result==0)return RUNNING;
        if(result<0)return error_status(errno);
        if(WIFEXITED(status)){child->exit.kind=EXITED;child->exit.code=(uint32_t)WEXITSTATUS(status);}
        else if(WIFSIGNALED(status)){child->exit.kind=SIGNALED;child->exit.code=(uint32_t)WTERMSIG(status);}
        else return HOST_FAILURE;
#endif
        child->done=1;
    }
    *out=child->exit;return OK;
}
int32_t hue_process_poll(void *child,ExitStatus *result){return observe(child,result,0);}
int32_t hue_process_wait(void *child,ExitStatus *result){return observe(child,result,1);}
void hue_process_close(void *opaque){
    Child *child=opaque;ExitStatus ignored;
    (void)observe(child,&ignored,1);
#ifdef _WIN32
    CloseHandle(child->process);
#endif
    free(child);
}

/* Output capture is a blocking operation, with merged stdout and stderr.
   Drain even after the caller's storage is full. No shell is involved. */
#ifndef _WIN32
static int high_fd(int fd){
    if(fd>=3)return fd;
    int high=fcntl(fd,F_DUPFD_CLOEXEC,3);
    int saved=errno;close(fd);errno=saved;
    return high;
}
#endif
uint64_t hue_process_capture(const char *exe,const uint8_t *args,uint64_t len,
                             uint8_t *out,uint64_t capacity,ExitStatus *exit,int32_t *status){
    *exit=(ExitStatus){0,0};
    CapturePipe capture;
#ifdef _WIN32
    SECURITY_ATTRIBUTES sa={sizeof(sa),NULL,TRUE};
    if(!CreatePipe(&capture.reader,&capture.writer,&sa,0)){*status=error_status(GetLastError());return 0;}
    if(!SetHandleInformation(capture.reader,HANDLE_FLAG_INHERIT,0)){
        *status=error_status(GetLastError());CloseHandle(capture.reader);CloseHandle(capture.writer);return 0;
    }
    capture.input=CreateFileW(L"NUL",GENERIC_READ,FILE_SHARE_READ|FILE_SHARE_WRITE,&sa,OPEN_EXISTING,FILE_ATTRIBUTE_NORMAL,NULL);
    if(capture.input==INVALID_HANDLE_VALUE){*status=error_status(GetLastError());CloseHandle(capture.reader);CloseHandle(capture.writer);return 0;}
#else
    int fds[2];
#ifdef __linux__
    if(pipe2(fds,O_CLOEXEC)!=0){*status=error_status(errno);return 0;}
#else
    if(pipe(fds)!=0){*status=error_status(errno);return 0;}
    if(fcntl(fds[0],F_SETFD,FD_CLOEXEC)<0 || fcntl(fds[1],F_SETFD,FD_CLOEXEC)<0){
        *status=error_status(errno);close(fds[0]);close(fds[1]);return 0;
    }
#endif
    capture.reader=high_fd(fds[0]);capture.writer=high_fd(fds[1]);
    if(capture.reader<0 || capture.writer<0){
        *status=HOST_FAILURE;if(capture.reader>=0)close(capture.reader);if(capture.writer>=0)close(capture.writer);return 0;
    }
    capture.input=open("/dev/null",O_RDONLY|O_CLOEXEC);
    if(capture.input>=0)capture.input=high_fd(capture.input);
    if(capture.input<0){*status=error_status(errno);close(capture.reader);close(capture.writer);return 0;}
#endif
    Child *child=spawn_impl(exe,args,len,status,&capture);
#ifdef _WIN32
    CloseHandle(capture.writer);CloseHandle(capture.input);
    if(!child){CloseHandle(capture.reader);return 0;}
#else
    close(capture.writer);close(capture.input);
    if(!child){close(capture.reader);return 0;}
#endif
    uint8_t buffer[4096];
    uint64_t used=0;
    int32_t result=OK;
    while(1){
#ifdef _WIN32
        DWORD n=0;
        if(!ReadFile(capture.reader,buffer,sizeof(buffer),&n,NULL)){
            DWORD err=GetLastError();
            if(err!=ERROR_BROKEN_PIPE)result=error_status(err);
            break;
        }
#else
        ssize_t n;
        do{n=read(capture.reader,buffer,sizeof(buffer));}while(n<0 && errno==EINTR);
        if(n<0){result=error_status(errno);break;}
#endif
        if(!n)break;
        uint64_t copy=(uint64_t)n;
        if(copy>capacity-used){copy=capacity-used;result=OUTPUT_LIMIT;}
        if(copy)memcpy(out+used,buffer,(size_t)copy);
        used+=copy;
    }
#ifdef _WIN32
    CloseHandle(capture.reader);
#else
    close(capture.reader);
#endif
    int32_t waited=observe(child,exit,1);
    hue_process_close(child);
    *status=waited==OK?result:waited;
    return used;
}
