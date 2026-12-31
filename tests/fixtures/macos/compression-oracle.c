/* Independent bounded raw block fixtures and actual Apple system zlib interop.
 * No vendor encoder generates the expected data. */
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <stdlib.h>
#include <zlib.h>
enum { MORE=0,LIMIT=1,INVALID=2,TRUNCATED=3,UNSUPPORTED=5,DONE=7 };
#define ERR(x) (UINT64_C(2147483647)+(x))
#define CHECK(x) do {if(!(x)){fprintf(stderr,"line %d: %s\n",__LINE__,#x);return 1;}}while(0)
#define DECL(codec) \
uint64_t hue_std_##codec##_encode(const uint8_t*,uint64_t,uint8_t*,uint64_t); \
uint64_t hue_std_##codec##_decode(const uint8_t*,uint64_t,uint8_t*,uint64_t,uint64_t); \
void *hue_std_##codec##_open_decoder(uint64_t); \
void hue_std_##codec##_close_decoder(void*); \
uint64_t hue_std_##codec##_consumed(void*); \
uint64_t hue_std_##codec##_written(void*); \
uint8_t hue_std_##codec##_step(void*,const uint8_t*,uint64_t,uint8_t*,uint64_t,uint8_t); \
void *hue_std_##codec##_open_encoder(uint64_t); \
void hue_std_##codec##_close_encoder(void*); \
uint64_t hue_std_##codec##_encode_consumed(void*); \
uint64_t hue_std_##codec##_encode_written(void*); \
uint8_t hue_std_##codec##_encode_step(void*,const uint8_t*,uint64_t,uint8_t*,uint64_t,uint8_t);
DECL(deflate)
DECL(zstd)
void *hue_std_zstd_open_decoder_window(uint64_t,uint8_t);

typedef uint64_t (*Decode)(const uint8_t*,uint64_t,uint8_t*,uint64_t,uint64_t);
typedef uint64_t (*Encode)(const uint8_t*,uint64_t,uint8_t*,uint64_t);
typedef struct {
    void *(*open)(uint64_t);void (*close)(void*);
    uint64_t (*consumed)(void*),(*written)(void*);
    uint8_t (*step)(void*,const uint8_t*,uint64_t,uint8_t*,uint64_t,uint8_t);
} Stream;
#define DEC_STREAM(codec) {hue_std_##codec##_open_decoder,hue_std_##codec##_close_decoder,hue_std_##codec##_consumed,hue_std_##codec##_written,hue_std_##codec##_step}
#define ENC_STREAM(codec) {hue_std_##codec##_open_encoder,hue_std_##codec##_close_encoder,hue_std_##codec##_encode_consumed,hue_std_##codec##_encode_written,hue_std_##codec##_encode_step}
typedef struct {Encode encode;Decode decode;Stream dec,enc;} Codec;
#define CODEC(codec) {hue_std_##codec##_encode,hue_std_##codec##_decode,DEC_STREAM(codec),ENC_STREAM(codec)}
enum { N=257, GUARD=8, CAP=1024 };
static int guards(const uint8_t *out,size_t used,size_t cap){
    for(size_t i=0;i<GUARD;i++)if(out[i]!=0xa5)return 0;
    for(size_t i=GUARD+used;i<GUARD+cap+GUARD;i++)if(out[i]!=0xa5)return 0;
    return 1;
}
static size_t min_size(size_t a,size_t b){return a<b?a:b;}
static int streaming(Stream s,uint64_t budget,const uint8_t *input,size_t len,uint8_t *output,size_t cap,size_t in_chunk,size_t out_chunk,int expect,size_t *result){
    void *h=s.open(budget);CHECK(h);
    size_t ip=0,op=0;uint8_t st=MORE;
    for(unsigned step=0;step<10000 && st==MORE;step++){
        size_t n=min_size(len-ip,in_chunk),limit=min_size(cap-op,out_chunk);
        uint8_t local[CAP+2*GUARD];memset(local,0xa5,sizeof(local));
        st=s.step(h,input+ip,n,local+GUARD,limit,(uint8_t)(ip+n==len));
        size_t c=s.consumed(h),w=s.written(h);
        CHECK(c<=n && w<=limit && w<=budget-op && guards(local,min_size(limit,(size_t)(budget-op)),CAP));
        memcpy(output+op,local+GUARD,w);ip+=c;op+=w;
        CHECK(c||w||st!=MORE);
    }
    CHECK(st==expect);
    if(expect==DONE)CHECK(ip==len);
    uint8_t sentinel[3]={11,22,33};
    CHECK(s.step(h,input,0,sentinel+1,1,1)==st && s.written(h)==0 && s.consumed(h)==0);
    CHECK(sentinel[0]==11 && sentinel[1]==22 && sentinel[2]==33);
    s.close(h);*result=op;return 0;
}
static int verify_codec(Codec c,const uint8_t *wire,size_t len,const uint8_t *empty,size_t empty_len,const uint8_t *expected){
    uint8_t out[CAP+2*GUARD],tail[CAP],packed[CAP],decoded[CAP];
    memset(out,0xa5,sizeof(out));
    CHECK(c.decode(wire,len,out+GUARD,N,N)==N && !memcmp(out+GUARD,expected,N) && guards(out,N,CAP));
    CHECK(c.decode(empty,empty_len,NULL,0,0)==0);
    CHECK(c.decode(NULL,0,NULL,0,0)>=ERR(LIMIT));
    void *no_space=c.dec.open(N);CHECK(no_space);
    CHECK(c.dec.step(no_space,wire,len,NULL,0,1)==MORE && c.dec.consumed(no_space)==0 && c.dec.written(no_space)==0);
    CHECK(c.dec.step(no_space,wire,len,out+GUARD,N,1)==DONE && c.dec.consumed(no_space)==len && c.dec.written(no_space)==N);
    CHECK(!memcmp(out+GUARD,expected,N) && guards(out,N,CAP));c.dec.close(no_space);
    for(size_t budget=0;budget<N;budget++){
        memset(out,0xa5,sizeof(out));
        CHECK(c.decode(wire,len,out+GUARD,N,budget)==ERR(LIMIT) && guards(out,budget,CAP));
        memset(out,0xa5,sizeof(out));
        CHECK(c.decode(wire,len,out+GUARD,budget,N)==ERR(LIMIT) && guards(out,budget,CAP));
    }
    CHECK(c.decode(wire,len,NULL,0,N)==ERR(LIMIT));
    for(size_t n=0;n<len;n++){
        memset(out,0xa5,sizeof(out));
        CHECK(c.decode(wire,n,out+GUARD,N,N)>=ERR(LIMIT) && guards(out,N,CAP));
    }
    memcpy(tail,wire,len);
    for(unsigned t=0;t<256;t++){
        tail[len]=(uint8_t)t;memset(out,0xa5,sizeof(out));
        CHECK(c.decode(tail,len+1,out+GUARD,N,N)==ERR(INVALID) && guards(out,N,CAP));
    }
    memcpy(tail+len,empty,empty_len);CHECK(c.decode(tail,len+empty_len,out+GUARD,N,N)==ERR(INVALID));
    unsigned chunks[]={1,2,7,19,43};
    for(size_t i=0;i<sizeof(chunks)/sizeof(chunks[0]);i++){
        size_t n=0;
        CHECK(!streaming(c.dec,N,wire,len,decoded,N,chunks[i],chunks[i],DONE,&n));
        CHECK(n==N && !memcmp(decoded,expected,N));
        CHECK(!streaming(c.dec,N-1,wire,len,decoded,N,chunks[i],chunks[i],LIMIT,&n));
        CHECK(n<=N-1);
        CHECK(!streaming(c.enc,CAP,expected,N,packed,CAP,chunks[i],chunks[i],DONE,&n));
        CHECK(n>0 && c.decode(packed,n,decoded,N,N)==N && !memcmp(decoded,expected,N));
    }
    size_t n=0;
    CHECK(!streaming(c.dec,0,empty,empty_len,decoded,0,1,1,DONE,&n) && n==0);
    CHECK(!streaming(c.enc,0,expected,N,packed,CAP,1,1,LIMIT,&n) && n==0);
    CHECK(c.encode(expected,N,NULL,0)==ERR(LIMIT));
    memset(out,0xa5,sizeof(out));
    CHECK(c.encode(expected,N,out+GUARD,1)==ERR(LIMIT) && guards(out,1,CAP));
    /* Encoders may use initialized capacity beyond the final count. */
    uint64_t written=c.encode(expected,N,out+GUARD,CAP);
    CHECK(written>0 && written<=CAP && guards(out,CAP,CAP));
    CHECK(c.decode(out+GUARD,written,decoded,N,N)==N && !memcmp(decoded,expected,N));
    return 0;
}
int main(void){
    uint8_t data[N];for(size_t i=0;i<N;i++)data[i]=(uint8_t)(i*37+11);
    // RFC 1951 final stored block, LEN=257, NLEN=~LEN.
    uint8_t deflate_wire[N+5]={0x01,0x01,0x01,0xfe,0xfe};memcpy(deflate_wire+5,data,N);
    const uint8_t empty_deflate[]={0x01,0,0,0xff,0xff};
    // RFC 8878 single-segment frame, two-byte content size (257-256),
    // final raw block header (257 << 3 | 1), followed by literal bytes.
    uint8_t zstd[N+10]={0x28,0xb5,0x2f,0xfd,0x60,1,0,9,8,0};memcpy(zstd+10,data,N);
    const uint8_t empty_zstd[]={0x28,0xb5,0x2f,0xfd,0x20,0,1,0,0};
    CHECK(!verify_codec((Codec)CODEC(deflate),deflate_wire,sizeof(deflate_wire),empty_deflate,sizeof(empty_deflate),data));
    CHECK(!verify_codec((Codec)CODEC(zstd),zstd,sizeof(zstd),empty_zstd,sizeof(empty_zstd),data));
    uint8_t invalid[CAP],bounded[CAP+2*GUARD];memset(bounded,0xa5,sizeof(bounded));
    memcpy(invalid,deflate_wire,sizeof(deflate_wire));invalid[3]^=1;
    CHECK(hue_std_deflate_decode(invalid,sizeof(deflate_wire),bounded+GUARD,N,N)==ERR(INVALID) && guards(bounded,N,CAP));
    memcpy(invalid,zstd,sizeof(zstd));invalid[0]^=1;
    CHECK(hue_std_zstd_decode(invalid,sizeof(zstd),bounded+GUARD,N,N)==ERR(INVALID) && guards(bounded,N,CAP));
    // A separate platform zlib instance must interoperate both ways.
    uint8_t encoded[CAP],decoded[N];z_stream zs={0};
    CHECK(deflateInit2(&zs,6,Z_DEFLATED,-MAX_WBITS,8,Z_DEFAULT_STRATEGY)==Z_OK);
    zs.next_in=data;zs.avail_in=N;zs.next_out=encoded;zs.avail_out=CAP;
    CHECK(deflate(&zs,Z_FINISH)==Z_STREAM_END);size_t len=zs.total_out;CHECK(deflateEnd(&zs)==Z_OK);
    CHECK(hue_std_deflate_decode(encoded,len,decoded,N,N)==N && !memcmp(decoded,data,N));
    uint64_t hue_len=hue_std_deflate_encode(data,N,encoded,CAP);CHECK(hue_len<=CAP);
    memset(&zs,0,sizeof(zs));CHECK(inflateInit2(&zs,-MAX_WBITS)==Z_OK);
    zs.next_in=encoded;zs.avail_in=(uInt)hue_len;zs.next_out=decoded;zs.avail_out=N;
    CHECK(inflate(&zs,Z_FINISH)==Z_STREAM_END && zs.total_out==N && zs.total_in==hue_len);
    CHECK(!memcmp(decoded,data,N) && inflateEnd(&zs)==Z_OK);
    // A windowed (not single-segment) raw frame declares 4096 bytes.
    uint8_t large_window[N+9]={0x28,0xb5,0x2f,0xfd,0,0x10,9,8,0};
    memcpy(large_window+9,data,N);
    CHECK(!hue_std_zstd_open_decoder_window(N,9) && !hue_std_zstd_open_decoder_window(N,26));
    void *h=hue_std_zstd_open_decoder_window(N,10);CHECK(h);
    uint8_t guarded[CAP+2*GUARD];memset(guarded,0xa5,sizeof(guarded));
    uint8_t st=hue_std_zstd_step(h,large_window,sizeof(large_window),guarded+GUARD,N,1);
    CHECK(st==LIMIT && hue_std_zstd_written(h)==0 && guards(guarded,0,CAP));hue_std_zstd_close_decoder(h);
    h=hue_std_zstd_open_decoder_window(N,12);CHECK(h);
    st=hue_std_zstd_step(h,large_window,sizeof(large_window),guarded+GUARD,N,1);
    CHECK(st==DONE && hue_std_zstd_written(h)==N && hue_std_zstd_consumed(h)==sizeof(large_window) && !memcmp(guarded+GUARD,data,N) && guards(guarded,N,CAP));hue_std_zstd_close_decoder(h);
    puts("RAW DEFLATE/Zstd exact vectors, all 514 short capacities per codec, 256 trailing bytes, chunked encode/decode, system zlib, window cap passed");
    return 0;
}
