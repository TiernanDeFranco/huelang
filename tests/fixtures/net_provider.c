/* Independently exercise the provider ABI without Hue or a remote host. */
#include "../../std/src/net/native.c"
#include <stdio.h>
#define CHECK(x) do { if(!(x)) { fprintf(stderr,"line %d: %s\n",__LINE__,#x); return 1; } } while(0)
int main(void) {
    const uint32_t local=UINT32_C(0x7f000001);
    for(unsigned trial=0;trial<16;trial++) {
        int32_t status=-1;
        Endpoint ep={0},peer={0},sender_ep={0};
        CHECK(!hue_net_tcp_listen(local,0,0,&status) && status==INVALID_INPUT);
        CHECK(!hue_net_tcp_connect(local,0,&status) && status==INVALID_INPUT);
        void *listener=hue_net_tcp_listen(local,0,4,&status);
        CHECK(listener && status==OK);
        CHECK(hue_net_listener_local(listener,&ep)==OK && ep.address==local && ep.port);
        CHECK(hue_net_listener_nonblocking(listener,1)==OK);
        CHECK(!hue_net_tcp_accept(listener,&peer,&status) && status==WOULD_BLOCK);
        CHECK(hue_net_listener_nonblocking(listener,0)==OK);
        void *client=hue_net_tcp_connect(ep.address,ep.port,&status);
        CHECK(client && status==OK);
        void *server=hue_net_tcp_accept(listener,&peer,&status);
        CHECK(server && status==OK && peer.address==local && peer.port);
        hue_net_listener_close(listener);
        uint8_t out[8]={99,99,99,99,99,99,99,99};
        const uint8_t data[]={17,42,91,8,3,7};
        CHECK(hue_net_stream_nonblocking(server,1)==OK);
        CHECK(hue_net_tcp_read(server,out+1,4,&status)==0 && status==WOULD_BLOCK);
        CHECK(hue_net_tcp_read(server,NULL,0,&status)==0 && status==OK);
        CHECK(hue_net_stream_nonblocking(server,0)==OK);
        CHECK(hue_net_tcp_write(client,data,1,&status)==1 && status==OK);
        CHECK(hue_net_tcp_read(server,out+1,4,&status)==1 && status==OK && out[1]==17 && out[0]==99 && out[2]==99);
        CHECK(hue_net_tcp_shutdown_write(client)==OK);
        CHECK(hue_net_tcp_read(server,out+1,4,&status)==0 && status==END_STREAM);
        hue_net_stream_close(server); hue_net_stream_close(client);

        void *rx=hue_net_udp_bind(local,0,&status);
        CHECK(rx && status==OK && hue_net_udp_local(rx,&ep)==OK && ep.port);
        void *tx=hue_net_udp_bind(local,0,&status);
        CHECK(tx && status==OK && hue_net_udp_local(tx,&sender_ep)==OK && sender_ep.port);
        CHECK(hue_net_udp_nonblocking(rx,1)==OK);
        CHECK(hue_net_udp_receive(rx,out+1,4,&peer,&status)==0 && status==WOULD_BLOCK);
        CHECK(hue_net_udp_nonblocking(rx,0)==OK);
        CHECK(hue_net_udp_send(tx,local,0,data,1,&status)==0 && status==INVALID_INPUT);
        CHECK(hue_net_udp_send(tx,ep.address,ep.port,data,sizeof(data),&status)==sizeof(data) && status==OK);
        memset(out,99,sizeof(out));
        CHECK(hue_net_udp_receive(rx,out+1,4,&peer,&status)==4 && status==TRUNCATED);
        CHECK(out[0]==99 && out[1]==17 && out[4]==8 && out[5]==99 && out[7]==99);
        CHECK(hue_net_udp_send(tx,ep.address,ep.port,data,1,&status)==1 && status==OK);
        CHECK(hue_net_udp_receive(rx,out+1,4,&peer,&status)==1 && status==OK);
        CHECK(peer.address==local && peer.port==sender_ep.port && out[1]==17);
        CHECK(hue_net_udp_send(tx,ep.address,ep.port,NULL,0,&status)==0 && status==OK);
        CHECK(hue_net_udp_receive(rx,NULL,0,&peer,&status)==0 && status==OK);
        CHECK(peer.address==local && peer.port==sender_ep.port);
        hue_net_udp_close(tx); hue_net_udp_close(rx);
    }
    puts("16 loopback TCP+UDP provider oracles passed"); return 0;
}
