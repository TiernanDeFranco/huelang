/* Real Darwin provider ABI. This helper only binds ephemeral loopback ports. */
#include "../../../std/src/net/native.c"
#include <signal.h>
#include <stdio.h>
#define CHECK(x) do { if(!(x)){fprintf(stderr,"line %d family %d: %s\n",__LINE__,family,#x);return 1;} } while(0)

static Endpoint6 loop6(void){Endpoint6 ep={0};ep.address[15]=1;return ep;}
static int same6(Endpoint6 *a,Endpoint6 *b){return a->port==b->port && a->scope==b->scope && !memcmp(a->address,b->address,16);}

static int udp_trial(int family){
    const uint32_t local=UINT32_C(0x7f000001);
    Endpoint dest4={0},source4={0},peer4={0};
    Endpoint6 dest6=loop6(),source6=loop6(),peer6={0},local6ep=loop6();
    int32_t st=-1;
    void *rx=family==4?hue_net_udp_bind(local,0,&st):hue_net_udp6_bind(&local6ep,&st);
    CHECK(rx && st==OK);
    void *tx=family==4?hue_net_udp_bind(local,0,&st):hue_net_udp6_bind(&local6ep,&st);
    CHECK(tx && st==OK);
    if(family==4){
        CHECK(hue_net_udp_local(rx,&dest4)==OK && dest4.address==local && dest4.port);
        CHECK(hue_net_udp_local(tx,&source4)==OK && source4.address==local && source4.port);
    }else{
        CHECK(hue_net_udp6_local(rx,&dest6)==OK && dest6.address[15]==1 && dest6.port && !dest6.scope);
        CHECK(hue_net_udp6_local(tx,&source6)==OK && source6.address[15]==1 && source6.port && !source6.scope);
    }
    CHECK(handle_nonblocking(rx,1)==OK);
    unsigned char bytes[6]={17,42,91,8,3,7},out[8];
    memset(out,99,sizeof(out));
#define RECEIVE(p,n) (family==4?hue_net_udp_receive(rx,p,n,&peer4,&st):hue_net_udp6_receive(rx,p,n,&peer6,&st))
#define SEND(p,n) (family==4?hue_net_udp_send(tx,dest4.address,dest4.port,p,n,&st):hue_net_udp6_send(tx,&dest6,p,n,&st))
#define PEER_OK (family==4?(peer4.address==source4.address && peer4.port==source4.port):same6(&peer6,&source6))
#define PEER_ZERO (family==4?(!peer4.address&&!peer4.port):(!peer6.address[15]&&!peer6.port&&!peer6.scope))
#define WAIT(ms) (family==4?hue_net_udp_wait_readable(rx,ms):hue_net_udp6_wait_readable(rx,ms))
    CHECK(RECEIVE(NULL,0)==0 && st==WOULD_BLOCK && PEER_ZERO);
    CHECK(RECEIVE(out+1,4)==0 && st==WOULD_BLOCK && PEER_ZERO);
    CHECK(handle_nonblocking(rx,0)==OK);
    // One-byte private scratch must distinguish empty and one-byte datagrams,
    // keep all caller bytes unchanged, and consume the packet precisely once.
    for(size_t n=0;n<=sizeof(bytes);n++){
        CHECK(SEND(bytes,n)==n && st==OK);
        CHECK(WAIT(1000)==OK);
        CHECK(RECEIVE(out+1,0)==0 && st==(n?TRUNCATED:OK) && PEER_OK);
        CHECK(WAIT(0)==TIMED_OUT);
        for(size_t i=0;i<sizeof(out);i++)CHECK(out[i]==99);
    }
    CHECK(SEND(NULL,0)==0 && st==OK);
    CHECK(WAIT(1000)==OK);
    CHECK(RECEIVE(NULL,0)==0 && st==OK && PEER_OK);
    CHECK(WAIT(0)==TIMED_OUT);
    CHECK(SEND(bytes,6)==6 && st==OK);
    CHECK(WAIT(1000)==OK);
    CHECK(RECEIVE(out+1,4)==4 && st==TRUNCATED && PEER_OK);
    CHECK(out[0]==99 && !memcmp(out+1,bytes,4) && out[5]==99 && out[6]==99 && out[7]==99);
    CHECK(WAIT(0)==TIMED_OUT);
    CHECK(SEND(bytes+5,1)==1 && st==OK);
    CHECK(WAIT(1000)==OK);
    CHECK(RECEIVE(out+1,4)==1 && st==OK && PEER_OK && out[1]==7);
    CHECK(WAIT(0)==TIMED_OUT);
    if(family==4){hue_net_udp_close(tx);hue_net_udp_close(rx);}
    else{hue_net_udp6_close(tx);hue_net_udp6_close(rx);}
#undef RECEIVE
#undef SEND
#undef PEER_OK
#undef PEER_ZERO
#undef WAIT
    return 0;
}

static int tcp_trial(int family){
    const uint32_t local=UINT32_C(0x7f000001);
    Endpoint ep={0},peer={0};Endpoint6 ep6=loop6(),peer6={0};
    int32_t st=-1;
    void *listener=family==4?hue_net_tcp_listen(local,0,4,&st):hue_net_tcp6_listen(&ep6,4,&st);
    CHECK(listener && st==OK);
    CHECK(family==4?hue_net_listener_local(listener,&ep)==OK:hue_net_tcp6_listener_local(listener,&ep6)==OK);
    void *client=family==4?hue_net_tcp_connect(ep.address,ep.port,&st):hue_net_tcp6_connect(&ep6,&st);
    CHECK(client && st==OK);
    void *server=family==4?hue_net_tcp_accept(listener,&peer,&st):hue_net_tcp6_accept(listener,&peer6,&st);
    CHECK(server && st==OK);
    CHECK(family==4?hue_net_tcp_shutdown_write(client)==OK:hue_net_tcp6_shutdown_write(client)==OK);
    unsigned char byte=0;
    CHECK((family==4?hue_net_tcp_read(server,&byte,1,&st):hue_net_tcp6_read(server,&byte,1,&st))==0 && st==END_STREAM);
    // With SIGPIPE unblocked and default disposition, EPIPE must return a
    // status without terminating this isolated helper. No global handler
    // changes are made to the caller or any application.
    CHECK((family==4?hue_net_tcp_write(client,&byte,1,&st):hue_net_tcp6_write(client,&byte,1,&st))==0 && st==IO_FAILURE);
    CHECK(errno==EPIPE);
    if(family==4){hue_net_stream_close(client);hue_net_stream_close(server);hue_net_listener_close(listener);}
    else{hue_net_tcp6_close(client);hue_net_tcp6_close(server);hue_net_tcp6_listener_close(listener);}
    return 0;
}
int main(void){
    const int family=0;
    CHECK(signal(SIGPIPE,SIG_DFL)!=SIG_ERR);
    sigset_t set;CHECK(sigemptyset(&set)==0);CHECK(sigaddset(&set,SIGPIPE)==0);
    CHECK(sigprocmask(SIG_UNBLOCK,&set,NULL)==0);
    for(int repeat=0;repeat<16;repeat++){
        CHECK(udp_trial(4)==0);CHECK(udp_trial(6)==0);
        CHECK(tcp_trial(4)==0);CHECK(tcp_trial(6)==0);
    }
    puts("Darwin: 32 UDP 0..6-byte truncation/dequeue and TCP default-SIGPIPE trials passed");
    return 0;
}
