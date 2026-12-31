/* Hosted IPv4 and IPv6 sockets. Every acquired wrapper owns one distinct native socket
 * and, on Windows, one balanced Winsock startup reference. */
#ifndef _WIN32
#define _POSIX_C_SOURCE 200809L
#endif
#include <stdint.h>
#include <stddef.h>
#include <stdlib.h>
#include <string.h>
#include <limits.h>
#include <errno.h>
#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <winsock2.h>
#include <ws2tcpip.h>
typedef SOCKET NativeSocket;
typedef int SockLen;
#define BAD_SOCKET INVALID_SOCKET
static int net_start(void) { WSADATA info; return WSAStartup(MAKEWORD(2,2), &info); }
static void net_stop(void) { WSACleanup(); }
static void native_close(NativeSocket s) { closesocket(s); }
static int native_error(void) { return WSAGetLastError(); }
#elif defined(__linux__) || defined(__APPLE__)
#include <sys/socket.h>
#include <sys/time.h>
#include <netinet/in.h>
#include <netdb.h>
#include <arpa/inet.h>
#include <unistd.h>
#include <fcntl.h>
#include <sys/uio.h>
#include <poll.h>
typedef int NativeSocket;
typedef socklen_t SockLen;
#define BAD_SOCKET (-1)
static int net_start(void) { return 0; }
static void net_stop(void) {}
static void native_close(NativeSocket s) { close(s); }
static int native_error(void) { return errno; }
#else
#error "std::net requires a hosted Windows, Linux or macOS provider"
#endif

enum { OK, WOULD_BLOCK, INTERRUPTED, END_STREAM, REFUSED, ADDRESS_IN_USE,
       INVALID_INPUT, NO_MEMORY, TRUNCATED, IO_FAILURE, TIMED_OUT };
typedef struct { NativeSocket value; } Handle;
typedef struct { uint32_t address; uint16_t port; } Endpoint;
_Static_assert(sizeof(Endpoint)==8 && offsetof(Endpoint,port)==4,"IPv4 endpoint ABI");
_Static_assert(sizeof(size_t)==8,"std::net uses the 64-bit Hue ABI");

static int32_t status_for(int e) {
#ifdef _WIN32
    switch(e) {
    case WSAEWOULDBLOCK: return WOULD_BLOCK;
    case WSAEINTR: return INTERRUPTED;
    case WSAECONNREFUSED: return REFUSED;
    case WSAEADDRINUSE: return ADDRESS_IN_USE;
    case WSAEINVAL: case WSAEAFNOSUPPORT: case WSAEMSGSIZE: return INVALID_INPUT;
    case WSAENOBUFS: return NO_MEMORY;
    case WSAETIMEDOUT: return TIMED_OUT;
    default: return IO_FAILURE;
    }
#else
    if(e==EAGAIN || e==EWOULDBLOCK) return WOULD_BLOCK;
    switch(e) {
    case EINTR: return INTERRUPTED;
    case ECONNREFUSED: return REFUSED;
    case EADDRINUSE: return ADDRESS_IN_USE;
    case EINVAL: case EAFNOSUPPORT: case EMSGSIZE: return INVALID_INPUT;
    case ENOMEM: case ENOBUFS: return NO_MEMORY;
    case ETIMEDOUT: return TIMED_OUT;
    default: return IO_FAILURE;
    }
#endif
}
static int32_t failure(void) { return status_for(native_error()); }
static struct sockaddr_in sockaddr_for(uint32_t addr,uint16_t port) {
    struct sockaddr_in result;
    memset(&result,0,sizeof(result));
#ifdef __APPLE__
    result.sin_len=sizeof(result);
#endif
    result.sin_family=AF_INET; result.sin_addr.s_addr=htonl(addr);
    result.sin_port=htons(port); return result;
}
static void endpoint_from(Endpoint *out,const struct sockaddr_in *addr) {
    out->address=ntohl(addr->sin_addr.s_addr); out->port=ntohs(addr->sin_port);
}
static void endpoint_clear(Endpoint *out) { memset(out,0,sizeof(*out)); }
static Handle *wrap(NativeSocket value,int32_t *status) {
    Handle *h=malloc(sizeof(*h));
    if(!h) { native_close(value); net_stop(); *status=NO_MEMORY; return NULL; }
    h->value=value; *status=OK; return h;
}
static NativeSocket open_socket(int kind,int32_t *status) {
    int err=net_start();
    if(err) { *status=status_for(err); return BAD_SOCKET; }
    NativeSocket s=socket(AF_INET,kind,0);
    if(s==BAD_SOCKET) { *status=failure(); net_stop(); }
    return s;
}
static void close_handle(void *opaque) {
    Handle *h=opaque; native_close(h->value); free(h); net_stop();
}
void hue_net_listener_close(void *h) { close_handle(h); }
void hue_net_stream_close(void *h) { close_handle(h); }
void hue_net_udp_close(void *h) { close_handle(h); }

static int32_t nonblocking(NativeSocket s,int enable) {
#ifdef _WIN32
    u_long mode=enable!=0;
    if(ioctlsocket(s,FIONBIO,&mode)!=0) return failure();
#else
    int flags=fcntl(s,F_GETFL,0);
    if(flags<0 || fcntl(s,F_SETFL,enable ? flags|O_NONBLOCK : flags&~O_NONBLOCK)<0) return failure();
#endif
    return OK;
}
static int32_t handle_nonblocking(void *h,uint8_t enable) {
    if(enable>1) return INVALID_INPUT;
    return nonblocking(((Handle*)h)->value,enable);
}
static int32_t handle_local(void *h,Endpoint *out) {
    struct sockaddr_in addr; memset(&addr,0,sizeof(addr)); SockLen len=(SockLen)sizeof(addr);
    endpoint_clear(out);
    if(getsockname(((Handle*)h)->value,(struct sockaddr*)&addr,&len)!=0) return failure();
    endpoint_from(out,&addr); return OK;
}
int32_t hue_net_listener_local(void *h,Endpoint *out) { return handle_local(h,out); }
int32_t hue_net_listener_nonblocking(void *h,uint8_t enabled) { return handle_nonblocking(h,enabled); }
int32_t hue_net_stream_local(void *h,Endpoint *out) { return handle_local(h,out); }
int32_t hue_net_stream_nonblocking(void *h,uint8_t enabled) { return handle_nonblocking(h,enabled); }
int32_t hue_net_udp_local(void *h,Endpoint *out) { return handle_local(h,out); }
int32_t hue_net_udp_nonblocking(void *h,uint8_t enabled) { return handle_nonblocking(h,enabled); }
void *hue_net_tcp_listen(uint32_t addr,uint16_t port,int32_t backlog,int32_t *status) {
    if(backlog<=0) { *status=INVALID_INPUT; return NULL; }
    NativeSocket s=open_socket(SOCK_STREAM,status);
    if(s==BAD_SOCKET) return NULL;
    struct sockaddr_in dest=sockaddr_for(addr,port);
    if(bind(s,(struct sockaddr*)&dest,sizeof(dest))!=0 || listen(s,backlog)!=0) {
        *status=failure(); native_close(s); net_stop(); return NULL;
    }
    return wrap(s,status);
}
void *hue_net_tcp_connect(uint32_t addr,uint16_t port,int32_t *status) {
    if(port==0) { *status=INVALID_INPUT; return NULL; }
    NativeSocket s=open_socket(SOCK_STREAM,status);
    if(s==BAD_SOCKET) return NULL;
    struct sockaddr_in dest=sockaddr_for(addr,port);
    if(connect(s,(struct sockaddr*)&dest,sizeof(dest))!=0) {
        *status=failure(); native_close(s); net_stop(); return NULL;
    }
    return wrap(s,status);
}
void *hue_net_tcp_accept(void *h,Endpoint *peer,int32_t *status) {
    struct sockaddr_in addr; memset(&addr,0,sizeof(addr)); SockLen len=(SockLen)sizeof(addr);
    endpoint_clear(peer);
    int err=net_start();
    if(err) { *status=status_for(err); return NULL; }
    NativeSocket s=accept(((Handle*)h)->value,(struct sockaddr*)&addr,&len);
    if(s==BAD_SOCKET) { *status=failure(); net_stop(); return NULL; }
    *status=nonblocking(s,0);
    if(*status!=OK) { native_close(s); net_stop(); return NULL; }
    Handle *result=wrap(s,status);
    if(result) endpoint_from(peer,&addr);
    return result;
}
int32_t hue_net_tcp_shutdown_write(void *h) {
#ifdef _WIN32
    return shutdown(((Handle*)h)->value,SD_SEND)==0 ? OK : failure();
#else
    return shutdown(((Handle*)h)->value,SHUT_WR)==0 ? OK : failure();
#endif
}
static int chunk(uint64_t length) { return length>(uint64_t)INT_MAX ? INT_MAX : (int)length; }
uint64_t hue_net_tcp_read(void *h,uint8_t *out,uint64_t cap,int32_t *status) {
    if(!cap) { *status=OK; return 0; }
    int n=recv(((Handle*)h)->value,(char*)out,chunk(cap),0);
    if(n<0) { *status=failure(); return 0; }
    *status=n==0 ? END_STREAM : OK; return (uint64_t)n;
}
uint64_t hue_net_tcp_write(void *h,const uint8_t *data,uint64_t count,int32_t *status) {
    if(!count) { *status=OK; return 0; }
#ifdef _WIN32
    int flags=0;
#else
    int flags=MSG_NOSIGNAL;
#endif
    int n=send(((Handle*)h)->value,(const char*)data,chunk(count),flags);
    if(n<0) { *status=failure(); return 0; }
    *status=OK; return (uint64_t)n;
}
void *hue_net_udp_bind(uint32_t addr,uint16_t port,int32_t *status) {
    NativeSocket s=open_socket(SOCK_DGRAM,status);
    if(s==BAD_SOCKET) return NULL;
    struct sockaddr_in dest=sockaddr_for(addr,port);
    if(bind(s,(struct sockaddr*)&dest,sizeof(dest))!=0) {
        *status=failure(); native_close(s); net_stop(); return NULL;
    }
    return wrap(s,status);
}
uint64_t hue_net_udp_send(void *h,uint32_t addr,uint16_t port,const uint8_t *data,uint64_t count,int32_t *status) {
    if(!port || count>65507) { *status=INVALID_INPUT; return 0; }
    struct sockaddr_in dest=sockaddr_for(addr,port);
    char empty=0;
    int n=sendto(((Handle*)h)->value,count ? (const char*)data : &empty,(int)count,0,
                 (struct sockaddr*)&dest,sizeof(dest));
    if(n<0) { *status=failure(); return 0; }
    *status=(uint64_t)n==count ? OK : IO_FAILURE; return (uint64_t)n;
}
uint64_t hue_net_udp_receive(void *h,uint8_t *out,uint64_t cap,Endpoint *peer,int32_t *status) {
    struct sockaddr_in addr; memset(&addr,0,sizeof(addr)); SockLen len=(SockLen)sizeof(addr);
    char empty=0; endpoint_clear(peer);
    int limit=chunk(cap);
#ifdef _WIN32
    int n=recvfrom(((Handle*)h)->value,limit ? (char*)out : &empty,limit,0,(struct sockaddr*)&addr,&len);
    if(n<0) {
        int err=native_error();
        if(err==WSAEMSGSIZE) { endpoint_from(peer,&addr); *status=TRUNCATED; return (uint64_t)limit; }
        *status=status_for(err); return 0;
    }
#else
    /* recvmsg reports truncation through msg_flags on both Linux and Darwin.
       Unlike Linux, Darwin recvfrom(MSG_TRUNC) need not return the full length. */
    /* Darwin may return immediately without an address or consuming a
       datagram for an iovec of length zero. Read one byte into private
       scratch; n>limit still reports truncation without exposing a byte. */
#ifdef __APPLE__
    size_t receive_capacity=limit ? (size_t)limit : 1;
#else
    size_t receive_capacity=(size_t)limit;
#endif
    struct iovec iov={limit ? (void*)out : &empty,receive_capacity};
    struct msghdr msg={0};
    msg.msg_name=&addr;msg.msg_namelen=len;msg.msg_iov=&iov;msg.msg_iovlen=1;
    ssize_t n=recvmsg(((Handle*)h)->value,&msg,0);
    if(n<0) { *status=failure(); return 0; }
    if((msg.msg_flags & MSG_TRUNC) || n>limit) {
        endpoint_from(peer,&addr); *status=TRUNCATED; return (uint64_t)limit;
    }
#endif
    endpoint_from(peer,&addr); *status=OK; return (uint64_t)n;
}

/* IPv6 uses a distinct release identity at the Hue boundary. An IPv6
 * listener/socket is v6-only; IPv4-mapped dual-stack policy is not implicit. */
typedef struct { uint8_t address[16]; uint16_t port; uint32_t scope; } Endpoint6;
_Static_assert(sizeof(Endpoint6)==24 && offsetof(Endpoint6,port)==16 &&
               offsetof(Endpoint6,scope)==20,"IPv6 endpoint ABI");
static struct sockaddr_in6 sockaddr6_for(const Endpoint6 *ep){
    struct sockaddr_in6 result;memset(&result,0,sizeof(result));
#ifdef __APPLE__
    result.sin6_len=sizeof(result);
#endif
    result.sin6_family=AF_INET6;result.sin6_port=htons(ep->port);
    memcpy(&result.sin6_addr,ep->address,16);result.sin6_scope_id=ep->scope;
    return result;
}
static void endpoint6_from(Endpoint6 *out,const struct sockaddr_in6 *addr){
    memset(out,0,sizeof(*out));
    memcpy(out->address,&addr->sin6_addr,16);
    out->port=ntohs(addr->sin6_port);out->scope=addr->sin6_scope_id;
}
static NativeSocket open_socket6(int kind,int32_t *status){
    int err=net_start();if(err){*status=status_for(err);return BAD_SOCKET;}
    NativeSocket s=socket(AF_INET6,kind,0);
    if(s==BAD_SOCKET){*status=failure();net_stop();return BAD_SOCKET;}
    int only=1;
    if(setsockopt(s,IPPROTO_IPV6,IPV6_V6ONLY,(const char*)&only,sizeof(only))!=0){
        *status=failure();native_close(s);net_stop();return BAD_SOCKET;
    }
    return s;
}
static int32_t local6(void *h,Endpoint6 *out){
    struct sockaddr_in6 addr;memset(&addr,0,sizeof(addr));SockLen len=sizeof(addr);
    memset(out,0,sizeof(*out));
    if(getsockname(((Handle*)h)->value,(struct sockaddr*)&addr,&len)!=0)return failure();
    if(addr.sin6_family!=AF_INET6 || len<(SockLen)sizeof(addr))return INVALID_INPUT;
    endpoint6_from(out,&addr);return OK;
}
void *hue_net_tcp6_listen(const Endpoint6 *ep,int32_t backlog,int32_t *status){
    if(backlog<=0){*status=INVALID_INPUT;return NULL;}
    NativeSocket s=open_socket6(SOCK_STREAM,status);if(s==BAD_SOCKET)return NULL;
    struct sockaddr_in6 addr=sockaddr6_for(ep);
    if(bind(s,(struct sockaddr*)&addr,sizeof(addr))!=0 || listen(s,backlog)!=0){
        *status=failure();native_close(s);net_stop();return NULL;
    }
    return wrap(s,status);
}
void *hue_net_tcp6_connect(const Endpoint6 *ep,int32_t *status){
    if(!ep->port){*status=INVALID_INPUT;return NULL;}
    NativeSocket s=open_socket6(SOCK_STREAM,status);if(s==BAD_SOCKET)return NULL;
    struct sockaddr_in6 addr=sockaddr6_for(ep);
    if(connect(s,(struct sockaddr*)&addr,sizeof(addr))!=0){
        *status=failure();native_close(s);net_stop();return NULL;
    }
    return wrap(s,status);
}
void *hue_net_tcp6_accept(void *h,Endpoint6 *peer,int32_t *status){
    struct sockaddr_in6 addr;memset(&addr,0,sizeof(addr));SockLen len=sizeof(addr);
    memset(peer,0,sizeof(*peer));
    int err=net_start();if(err){*status=status_for(err);return NULL;}
    NativeSocket s=accept(((Handle*)h)->value,(struct sockaddr*)&addr,&len);
    if(s==BAD_SOCKET){*status=failure();net_stop();return NULL;}
    if(addr.sin6_family!=AF_INET6 || len<(SockLen)sizeof(addr)){
        *status=INVALID_INPUT;native_close(s);net_stop();return NULL;
    }
    *status=nonblocking(s,0);
    if(*status!=OK){native_close(s);net_stop();return NULL;}
    Handle *result=wrap(s,status);
    if(result)endpoint6_from(peer,&addr);return result;
}
void hue_net_tcp6_listener_close(void *h){close_handle(h);}
void hue_net_tcp6_close(void *h){close_handle(h);}
int32_t hue_net_tcp6_listener_local(void *h,Endpoint6 *out){return local6(h,out);}
int32_t hue_net_tcp6_local(void *h,Endpoint6 *out){return local6(h,out);}
int32_t hue_net_tcp6_listener_nonblocking(void *h,uint8_t enabled){return handle_nonblocking(h,enabled);}
int32_t hue_net_tcp6_nonblocking(void *h,uint8_t enabled){return handle_nonblocking(h,enabled);}
int32_t hue_net_tcp6_shutdown_write(void *h){return hue_net_tcp_shutdown_write(h);}
uint64_t hue_net_tcp6_read(void *h,uint8_t *out,uint64_t cap,int32_t *status){
    return hue_net_tcp_read(h,out,cap,status);
}
uint64_t hue_net_tcp6_write(void *h,const uint8_t *data,uint64_t count,int32_t *status){
    return hue_net_tcp_write(h,data,count,status);
}

void *hue_net_udp6_bind(const Endpoint6 *ep,int32_t *status){
    NativeSocket s=open_socket6(SOCK_DGRAM,status);if(s==BAD_SOCKET)return NULL;
    struct sockaddr_in6 dest=sockaddr6_for(ep);
    if(bind(s,(struct sockaddr*)&dest,sizeof(dest))!=0){
        *status=failure();native_close(s);net_stop();return NULL;
    }
    return wrap(s,status);
}
void hue_net_udp6_close(void *h){close_handle(h);}
int32_t hue_net_udp6_local(void *h,Endpoint6 *out){return local6(h,out);}
int32_t hue_net_udp6_nonblocking(void *h,uint8_t enabled){return handle_nonblocking(h,enabled);}
uint64_t hue_net_udp6_send(void *h,const Endpoint6 *ep,const uint8_t *data,uint64_t count,int32_t *status){
    if(!ep->port || count>65527){*status=INVALID_INPUT;return 0;}
    struct sockaddr_in6 dest=sockaddr6_for(ep);char empty=0;
    int n=sendto(((Handle*)h)->value,count?(const char*)data:&empty,(int)count,0,
                 (struct sockaddr*)&dest,sizeof(dest));
    if(n<0){*status=failure();return 0;}
    *status=(uint64_t)n==count?OK:IO_FAILURE;return (uint64_t)n;
}
uint64_t hue_net_udp6_receive(void *h,uint8_t *out,uint64_t cap,Endpoint6 *peer,int32_t *status){
    struct sockaddr_in6 addr;memset(&addr,0,sizeof(addr));SockLen len=sizeof(addr);
    char empty=0;memset(peer,0,sizeof(*peer));int limit=chunk(cap);
#ifdef _WIN32
    int n=recvfrom(((Handle*)h)->value,limit?(char*)out:&empty,limit,0,(struct sockaddr*)&addr,&len);
    if(n<0){
        int err=native_error();
        if(err==WSAEMSGSIZE){
            if(addr.sin6_family!=AF_INET6 || len<(SockLen)sizeof(addr)){*status=INVALID_INPUT;return 0;}
            endpoint6_from(peer,&addr);*status=TRUNCATED;return (uint64_t)limit;
        }
        *status=status_for(err);return 0;
    }
#else
    /* See IPv4: Darwin needs a real receive byte even for cap==0. */
#ifdef __APPLE__
    size_t receive_capacity=limit ? (size_t)limit : 1;
#else
    size_t receive_capacity=(size_t)limit;
#endif
    struct iovec iov={limit?(void*)out:&empty,receive_capacity};
    struct msghdr msg={0};
    msg.msg_name=&addr;msg.msg_namelen=len;msg.msg_iov=&iov;msg.msg_iovlen=1;
    ssize_t n=recvmsg(((Handle*)h)->value,&msg,0);
    if(n<0){*status=failure();return 0;}
    len=msg.msg_namelen;
#endif
    if(addr.sin6_family!=AF_INET6 || len<(SockLen)sizeof(addr)){*status=INVALID_INPUT;return 0;}
    endpoint6_from(peer,&addr);
#ifndef _WIN32
    if(msg.msg_flags & MSG_TRUNC){*status=TRUNCATED;return (uint64_t)limit;}
#endif
    if(n>limit){*status=TRUNCATED;return (uint64_t)limit;}
    *status=OK;return (uint64_t)n;
}

/* Blocking OS hostname resolution, one record per usable endpoint. No
 * reverse lookup, service lookup, implicit IDN conversion or connections. */
enum { RESOLVE_CAPACITY=11, NAME_NOT_FOUND=12, RESOLVE_RETRY=13 };
typedef struct { uint32_t family; uint8_t address[16]; uint16_t port; uint32_t scope; } ResolvedEndpoint;
_Static_assert(sizeof(ResolvedEndpoint)==28 && offsetof(ResolvedEndpoint,address)==4 &&
               offsetof(ResolvedEndpoint,port)==20 && offsetof(ResolvedEndpoint,scope)==24,
               "resolved endpoint ABI");
static int32_t resolver_error(int code){
    if(code==EAI_NONAME)return NAME_NOT_FOUND;
    if(code==EAI_AGAIN)return RESOLVE_RETRY;
    if(code==EAI_MEMORY)return NO_MEMORY;
    if(code==EAI_FAMILY || code==EAI_BADFLAGS || code==EAI_SOCKTYPE || code==EAI_SERVICE)return INVALID_INPUT;
    return IO_FAILURE;
}
uint64_t hue_net_resolve_host(const char *name,uint16_t port,uint8_t family,
                              ResolvedEndpoint *out,uint64_t cap,int32_t *status){
    if(family!=0 && family!=4 && family!=6){*status=INVALID_INPUT;return 0;}
    size_t n=0;
    for(;name[n];n++){
        unsigned char ch=(unsigned char)name[n];
        if(n>=253 || ch<=32 || ch>=127){*status=INVALID_INPUT;return 0;}
    }
    if(!n){*status=INVALID_INPUT;return 0;}
    int error=net_start();if(error){*status=status_for(error);return 0;}
    struct addrinfo hints;memset(&hints,0,sizeof(hints));
    hints.ai_family=family==4?AF_INET:family==6?AF_INET6:AF_UNSPEC;
    hints.ai_socktype=SOCK_STREAM;
    struct addrinfo *list=NULL;
    error=getaddrinfo(name,NULL,&hints,&list);
    if(error){*status=resolver_error(error);net_stop();return 0;}
    uint64_t count=0;*status=OK;
    for(const struct addrinfo *item=list;item;item=item->ai_next){
        ResolvedEndpoint entry;memset(&entry,0,sizeof(entry));entry.port=port;
        if(item->ai_family==AF_INET && item->ai_addrlen>=sizeof(struct sockaddr_in)){
            const struct sockaddr_in *a=(const struct sockaddr_in*)item->ai_addr;
            entry.family=4;memcpy(entry.address,&a->sin_addr,4);
        }else if(item->ai_family==AF_INET6 && item->ai_addrlen>=sizeof(struct sockaddr_in6)){
            const struct sockaddr_in6 *a=(const struct sockaddr_in6*)item->ai_addr;
            entry.family=6;memcpy(entry.address,&a->sin6_addr,16);entry.scope=a->sin6_scope_id;
        }else continue;
        if(count==cap){*status=RESOLVE_CAPACITY;break;}
        out[count++]=entry;
    }
    if(!count && *status==OK)*status=NAME_NOT_FOUND;
    freeaddrinfo(list);net_stop();return count;
}

/* Explicit bounded readiness wait. Ready is permission to retry the
 * actual socket operation, not a promise that it will succeed. EOF and
 * terminal errors wake a read/write wait. No socket mode is changed. */
static int32_t wait_socket(void *opaque,uint8_t writing,uint32_t timeout_ms){
    if(timeout_ms>INT_MAX || writing>1)return INVALID_INPUT;
    NativeSocket s=((Handle*)opaque)->value;
#ifdef _WIN32
    fd_set ready,exception;FD_ZERO(&ready);FD_ZERO(&exception);
    FD_SET(s,&ready);FD_SET(s,&exception);
    struct timeval timeout;
    timeout.tv_sec=(long)(timeout_ms/1000u);
    timeout.tv_usec=(long)((timeout_ms%1000u)*1000u);
    int rc=select(0,writing?NULL:&ready,writing?&ready:NULL,&exception,&timeout);
    if(rc==SOCKET_ERROR)return failure();
    return rc==0?TIMED_OUT:OK;
#else
    struct pollfd desc;desc.fd=s;desc.events=writing?POLLOUT:POLLIN;desc.revents=0;
    int rc=poll(&desc,1,(int)timeout_ms);
    if(rc<0)return failure();
    if(rc==0)return TIMED_OUT;
    if(desc.revents&POLLNVAL)return IO_FAILURE;
    return OK;
#endif
}
int32_t hue_net_listener_wait(void *h,uint32_t ms){return wait_socket(h,0,ms);}
int32_t hue_net_tcp_wait_readable(void *h,uint32_t ms){return wait_socket(h,0,ms);}
int32_t hue_net_tcp_wait_writable(void *h,uint32_t ms){return wait_socket(h,1,ms);}
int32_t hue_net_udp_wait_readable(void *h,uint32_t ms){return wait_socket(h,0,ms);}
int32_t hue_net_udp_wait_writable(void *h,uint32_t ms){return wait_socket(h,1,ms);}
int32_t hue_net_tcp6_listener_wait(void *h,uint32_t ms){return wait_socket(h,0,ms);}
int32_t hue_net_tcp6_wait_readable(void *h,uint32_t ms){return wait_socket(h,0,ms);}
int32_t hue_net_tcp6_wait_writable(void *h,uint32_t ms){return wait_socket(h,1,ms);}
int32_t hue_net_udp6_wait_readable(void *h,uint32_t ms){return wait_socket(h,0,ms);}
int32_t hue_net_udp6_wait_writable(void *h,uint32_t ms){return wait_socket(h,1,ms);}


// Per-handle native blocking I/O limits. Zero restores an unbounded
// timeout. No socket mode, ownership, or connect/accept policy changes.
static int32_t set_io_timeout(void *opaque,int option,uint32_t ms){
    if(ms>INT_MAX)return INVALID_INPUT;
    NativeSocket s=((Handle*)opaque)->value;
#ifdef _WIN32
    DWORD duration=(DWORD)ms;
    if(setsockopt(s,SOL_SOCKET,option,(const char*)&duration,sizeof(duration))!=0)return failure();
#else
    struct timeval duration;
    duration.tv_sec=(long)(ms/1000u);
    duration.tv_usec=(long)((ms%1000u)*1000u);
    if(setsockopt(s,SOL_SOCKET,option,&duration,sizeof(duration))!=0)return failure();
#endif
    return OK;
}
static int32_t get_io_timeout(void *opaque,int option,uint32_t *out){
    NativeSocket s=((Handle*)opaque)->value;
    *out=0;
#ifdef _WIN32
    DWORD duration=0;SockLen length=(SockLen)sizeof(duration);
    if(getsockopt(s,SOL_SOCKET,option,(char*)&duration,&length)!=0)return failure();
    if(length!=sizeof(duration))return IO_FAILURE;
    *out=(uint32_t)duration;
#else
    struct timeval duration;memset(&duration,0,sizeof(duration));
    SockLen length=(SockLen)sizeof(duration);
    if(getsockopt(s,SOL_SOCKET,option,&duration,&length)!=0)return failure();
    if(length!=sizeof(duration)||duration.tv_sec<0||duration.tv_usec<0||duration.tv_usec>=1000000)return IO_FAILURE;
    if((uint64_t)duration.tv_sec>UINT32_MAX/1000u)return IO_FAILURE;
    uint64_t ms=(uint64_t)duration.tv_sec*1000u+((uint64_t)duration.tv_usec+999u)/1000u;
    if(ms>UINT32_MAX)return IO_FAILURE;
    *out=(uint32_t)ms;
#endif
    return OK;
}
int32_t hue_net_tcp_set_read_timeout(void *h,uint32_t ms){return set_io_timeout(h,SO_RCVTIMEO,ms);}
int32_t hue_net_tcp_read_timeout(void *h,uint32_t *out){return get_io_timeout(h,SO_RCVTIMEO,out);}
int32_t hue_net_tcp_set_write_timeout(void *h,uint32_t ms){return set_io_timeout(h,SO_SNDTIMEO,ms);}
int32_t hue_net_tcp_write_timeout(void *h,uint32_t *out){return get_io_timeout(h,SO_SNDTIMEO,out);}
int32_t hue_net_tcp6_set_read_timeout(void *h,uint32_t ms){return set_io_timeout(h,SO_RCVTIMEO,ms);}
int32_t hue_net_tcp6_read_timeout(void *h,uint32_t *out){return get_io_timeout(h,SO_RCVTIMEO,out);}
int32_t hue_net_tcp6_set_write_timeout(void *h,uint32_t ms){return set_io_timeout(h,SO_SNDTIMEO,ms);}
int32_t hue_net_tcp6_write_timeout(void *h,uint32_t *out){return get_io_timeout(h,SO_SNDTIMEO,out);}
int32_t hue_net_udp_set_read_timeout(void *h,uint32_t ms){return set_io_timeout(h,SO_RCVTIMEO,ms);}
int32_t hue_net_udp_read_timeout(void *h,uint32_t *out){return get_io_timeout(h,SO_RCVTIMEO,out);}
int32_t hue_net_udp_set_write_timeout(void *h,uint32_t ms){return set_io_timeout(h,SO_SNDTIMEO,ms);}
int32_t hue_net_udp_write_timeout(void *h,uint32_t *out){return get_io_timeout(h,SO_SNDTIMEO,out);}
int32_t hue_net_udp6_set_read_timeout(void *h,uint32_t ms){return set_io_timeout(h,SO_RCVTIMEO,ms);}
int32_t hue_net_udp6_read_timeout(void *h,uint32_t *out){return get_io_timeout(h,SO_RCVTIMEO,out);}
int32_t hue_net_udp6_set_write_timeout(void *h,uint32_t ms){return set_io_timeout(h,SO_SNDTIMEO,ms);}
int32_t hue_net_udp6_write_timeout(void *h,uint32_t *out){return get_io_timeout(h,SO_SNDTIMEO,out);}
