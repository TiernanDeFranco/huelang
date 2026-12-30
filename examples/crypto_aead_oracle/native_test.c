#include <assert.h>
#include "../../std/src/crypto/aead.c"
static uint32_t word(const uint8_t *p){return (uint32_t)p[0]|((uint32_t)p[1]<<8)|((uint32_t)p[2]<<16)|((uint32_t)p[3]<<24);}
#define NONCE(n) word((n).bytes),word((n).bytes+4),word((n).bytes+8)
static const uint8_t key0[32]={0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0};
static const uint8_t nonce0[12]={0,0,0,0,0,0,0,0,0,0,0,0};
static const uint8_t aad0[1]={0};
static const uint8_t msg0[1]={0};
static const uint8_t cipher0[16]={83,15,138,251,199,69,54,185,169,99,180,241,196,203,115,139};
static void test0(void){
    HueNonce nonce;memcpy(nonce.bytes,nonce0,12);
    void *k=hue_aes256_gcm_open(key0,32);assert(k);
    uint8_t encrypted[18],out[2];
    memset(encrypted,0xA5,sizeof encrypted);memset(out,0xA5,sizeof out);
    assert(hue_aes256_gcm_seal(k,NONCE(nonce),aad0,0,msg0,0,encrypted+1,16));
    assert(encrypted[0]==0xA5&&encrypted[17]==0xA5);
    assert(memcmp(encrypted+1,cipher0,16)==0);
    assert(hue_aes256_gcm_open_message(k,NONCE(nonce),aad0,0,encrypted+1,16,out+1,0));
    assert(memcmp(out+1,msg0,0)==0&&out[0]==0xA5&&out[1]==0xA5);
    for(unsigned byte=0;byte<16;++byte){
        encrypted[1+byte]^=1;memset(out,0xA5,sizeof out);
        assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad0,0,encrypted+1,16,out+1,0));
        for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
        encrypted[1+byte]^=1;
    }
    nonce.bytes[0]^=1;assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad0,0,encrypted+1,16,out+1,0));
    for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
    nonce.bytes[0]^=1;
    if(0) {
        uint8_t wrong_aad[1];memcpy(wrong_aad,aad0,0);wrong_aad[0]^=1;
        assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),wrong_aad,0,encrypted+1,16,out+1,0));
        for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
    }
    if(0) {
        encrypted[1]^=1;
        assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad0,0,encrypted+1,16,out+1,0));
        for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
        encrypted[1]^=1;
    }
    uint8_t wrong_key[32];memcpy(wrong_key,key0,32);wrong_key[0]^=1;
    void *other=hue_aes256_gcm_open(wrong_key,32);assert(other);
    assert(!hue_aes256_gcm_open_message(other,NONCE(nonce),aad0,0,encrypted+1,16,out+1,0));
    for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
    hue_aes256_gcm_close(other);
    assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad0,0,encrypted+1,15,out+1,0));
    assert(!hue_aes256_gcm_seal(k,NONCE(nonce),aad0,0,msg0,0,encrypted+1,15));
    hue_aes256_gcm_close(k);
}
static const uint8_t key1[32]={0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0};
static const uint8_t nonce1[12]={0,0,0,0,0,0,0,0,0,0,0,0};
static const uint8_t aad1[1]={0};
static const uint8_t msg1[16]={0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0};
static const uint8_t cipher1[32]={206,167,64,61,77,96,107,110,7,78,197,211,186,243,157,24,208,209,200,167,153,153,107,240,38,91,152,181,212,138,185,25};
static void test1(void){
    HueNonce nonce;memcpy(nonce.bytes,nonce1,12);
    void *k=hue_aes256_gcm_open(key1,32);assert(k);
    uint8_t encrypted[34],out[18];
    memset(encrypted,0xA5,sizeof encrypted);memset(out,0xA5,sizeof out);
    assert(hue_aes256_gcm_seal(k,NONCE(nonce),aad1,0,msg1,16,encrypted+1,32));
    assert(encrypted[0]==0xA5&&encrypted[33]==0xA5);
    assert(memcmp(encrypted+1,cipher1,32)==0);
    assert(hue_aes256_gcm_open_message(k,NONCE(nonce),aad1,0,encrypted+1,32,out+1,16));
    assert(memcmp(out+1,msg1,16)==0&&out[0]==0xA5&&out[17]==0xA5);
    for(unsigned byte=0;byte<16;++byte){
        encrypted[17+byte]^=1;memset(out,0xA5,sizeof out);
        assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad1,0,encrypted+1,32,out+1,16));
        for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
        encrypted[17+byte]^=1;
    }
    nonce.bytes[0]^=1;assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad1,0,encrypted+1,32,out+1,16));
    for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
    nonce.bytes[0]^=1;
    if(0) {
        uint8_t wrong_aad[1];memcpy(wrong_aad,aad1,0);wrong_aad[0]^=1;
        assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),wrong_aad,0,encrypted+1,32,out+1,16));
        for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
    }
    if(16) {
        encrypted[1]^=1;
        assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad1,0,encrypted+1,32,out+1,16));
        for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
        encrypted[1]^=1;
    }
    uint8_t wrong_key[32];memcpy(wrong_key,key1,32);wrong_key[0]^=1;
    void *other=hue_aes256_gcm_open(wrong_key,32);assert(other);
    assert(!hue_aes256_gcm_open_message(other,NONCE(nonce),aad1,0,encrypted+1,32,out+1,16));
    for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
    hue_aes256_gcm_close(other);
    assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad1,0,encrypted+1,31,out+1,16));
    assert(!hue_aes256_gcm_seal(k,NONCE(nonce),aad1,0,msg1,16,encrypted+1,31));
    hue_aes256_gcm_close(k);
}
static const uint8_t key2[32]={1,18,35,52,69,86,103,120,137,154,171,188,205,222,239,0,17,34,51,68,85,102,119,136,153,170,187,204,221,238,255,16};
static const uint8_t nonce2[12]={1,32,63,94,125,156,187,218,249,24,55,86};
static const uint8_t aad2[1]={0};
static const uint8_t msg2[1]={1};
static const uint8_t cipher2[17]={111,228,118,12,216,224,84,148,225,53,116,73,177,235,68,196,216};
static void test2(void){
    HueNonce nonce;memcpy(nonce.bytes,nonce2,12);
    void *k=hue_aes256_gcm_open(key2,32);assert(k);
    uint8_t encrypted[19],out[3];
    memset(encrypted,0xA5,sizeof encrypted);memset(out,0xA5,sizeof out);
    assert(hue_aes256_gcm_seal(k,NONCE(nonce),aad2,0,msg2,1,encrypted+1,17));
    assert(encrypted[0]==0xA5&&encrypted[18]==0xA5);
    assert(memcmp(encrypted+1,cipher2,17)==0);
    assert(hue_aes256_gcm_open_message(k,NONCE(nonce),aad2,0,encrypted+1,17,out+1,1));
    assert(memcmp(out+1,msg2,1)==0&&out[0]==0xA5&&out[2]==0xA5);
    for(unsigned byte=0;byte<16;++byte){
        encrypted[2+byte]^=1;memset(out,0xA5,sizeof out);
        assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad2,0,encrypted+1,17,out+1,1));
        for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
        encrypted[2+byte]^=1;
    }
    nonce.bytes[0]^=1;assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad2,0,encrypted+1,17,out+1,1));
    for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
    nonce.bytes[0]^=1;
    if(0) {
        uint8_t wrong_aad[1];memcpy(wrong_aad,aad2,0);wrong_aad[0]^=1;
        assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),wrong_aad,0,encrypted+1,17,out+1,1));
        for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
    }
    if(1) {
        encrypted[1]^=1;
        assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad2,0,encrypted+1,17,out+1,1));
        for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
        encrypted[1]^=1;
    }
    uint8_t wrong_key[32];memcpy(wrong_key,key2,32);wrong_key[0]^=1;
    void *other=hue_aes256_gcm_open(wrong_key,32);assert(other);
    assert(!hue_aes256_gcm_open_message(other,NONCE(nonce),aad2,0,encrypted+1,17,out+1,1));
    for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
    hue_aes256_gcm_close(other);
    assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad2,0,encrypted+1,16,out+1,1));
    assert(!hue_aes256_gcm_seal(k,NONCE(nonce),aad2,0,msg2,1,encrypted+1,16));
    hue_aes256_gcm_close(k);
}
static const uint8_t key3[32]={15,32,49,66,83,100,117,134,151,168,185,202,219,236,253,14,31,48,65,82,99,116,133,150,167,184,201,218,235,252,13,30};
static const uint8_t nonce3[12]={15,46,77,108,139,170,201,232,7,38,69,100};
static const uint8_t aad3[7]={15,74,133,192,251,54,113};
static const uint8_t msg3[15]={15,28,41,54,67,80,93,106,119,132,145,158,171,184,197};
static const uint8_t cipher3[31]={59,164,49,218,120,197,158,204,26,250,12,217,16,115,12,163,143,225,0,173,15,103,143,145,129,75,189,75,203,203,97};
static void test3(void){
    HueNonce nonce;memcpy(nonce.bytes,nonce3,12);
    void *k=hue_aes256_gcm_open(key3,32);assert(k);
    uint8_t encrypted[33],out[17];
    memset(encrypted,0xA5,sizeof encrypted);memset(out,0xA5,sizeof out);
    assert(hue_aes256_gcm_seal(k,NONCE(nonce),aad3,7,msg3,15,encrypted+1,31));
    assert(encrypted[0]==0xA5&&encrypted[32]==0xA5);
    assert(memcmp(encrypted+1,cipher3,31)==0);
    assert(hue_aes256_gcm_open_message(k,NONCE(nonce),aad3,7,encrypted+1,31,out+1,15));
    assert(memcmp(out+1,msg3,15)==0&&out[0]==0xA5&&out[16]==0xA5);
    for(unsigned byte=0;byte<16;++byte){
        encrypted[16+byte]^=1;memset(out,0xA5,sizeof out);
        assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad3,7,encrypted+1,31,out+1,15));
        for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
        encrypted[16+byte]^=1;
    }
    nonce.bytes[0]^=1;assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad3,7,encrypted+1,31,out+1,15));
    for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
    nonce.bytes[0]^=1;
    if(7) {
        uint8_t wrong_aad[7];memcpy(wrong_aad,aad3,7);wrong_aad[0]^=1;
        assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),wrong_aad,7,encrypted+1,31,out+1,15));
        for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
    }
    if(15) {
        encrypted[1]^=1;
        assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad3,7,encrypted+1,31,out+1,15));
        for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
        encrypted[1]^=1;
    }
    uint8_t wrong_key[32];memcpy(wrong_key,key3,32);wrong_key[0]^=1;
    void *other=hue_aes256_gcm_open(wrong_key,32);assert(other);
    assert(!hue_aes256_gcm_open_message(other,NONCE(nonce),aad3,7,encrypted+1,31,out+1,15));
    for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
    hue_aes256_gcm_close(other);
    assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad3,7,encrypted+1,30,out+1,15));
    assert(!hue_aes256_gcm_seal(k,NONCE(nonce),aad3,7,msg3,15,encrypted+1,30));
    hue_aes256_gcm_close(k);
}
static const uint8_t key4[32]={16,33,50,67,84,101,118,135,152,169,186,203,220,237,254,15,32,49,66,83,100,117,134,151,168,185,202,219,236,253,14,31};
static const uint8_t nonce4[12]={16,47,78,109,140,171,202,233,8,39,70,101};
static const uint8_t aad4[16]={16,75,134,193,252,55,114,173,232,35,94,153,212,15,74,133};
static const uint8_t msg4[16]={16,29,42,55,68,81,94,107,120,133,146,159,172,185,198,211};
static const uint8_t cipher4[32]={211,135,197,125,183,3,198,4,17,49,50,102,244,133,22,168,214,254,12,70,201,64,215,42,90,199,110,25,185,231,126,144};
static void test4(void){
    HueNonce nonce;memcpy(nonce.bytes,nonce4,12);
    void *k=hue_aes256_gcm_open(key4,32);assert(k);
    uint8_t encrypted[34],out[18];
    memset(encrypted,0xA5,sizeof encrypted);memset(out,0xA5,sizeof out);
    assert(hue_aes256_gcm_seal(k,NONCE(nonce),aad4,16,msg4,16,encrypted+1,32));
    assert(encrypted[0]==0xA5&&encrypted[33]==0xA5);
    assert(memcmp(encrypted+1,cipher4,32)==0);
    assert(hue_aes256_gcm_open_message(k,NONCE(nonce),aad4,16,encrypted+1,32,out+1,16));
    assert(memcmp(out+1,msg4,16)==0&&out[0]==0xA5&&out[17]==0xA5);
    for(unsigned byte=0;byte<16;++byte){
        encrypted[17+byte]^=1;memset(out,0xA5,sizeof out);
        assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad4,16,encrypted+1,32,out+1,16));
        for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
        encrypted[17+byte]^=1;
    }
    nonce.bytes[0]^=1;assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad4,16,encrypted+1,32,out+1,16));
    for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
    nonce.bytes[0]^=1;
    if(16) {
        uint8_t wrong_aad[16];memcpy(wrong_aad,aad4,16);wrong_aad[0]^=1;
        assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),wrong_aad,16,encrypted+1,32,out+1,16));
        for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
    }
    if(16) {
        encrypted[1]^=1;
        assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad4,16,encrypted+1,32,out+1,16));
        for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
        encrypted[1]^=1;
    }
    uint8_t wrong_key[32];memcpy(wrong_key,key4,32);wrong_key[0]^=1;
    void *other=hue_aes256_gcm_open(wrong_key,32);assert(other);
    assert(!hue_aes256_gcm_open_message(other,NONCE(nonce),aad4,16,encrypted+1,32,out+1,16));
    for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
    hue_aes256_gcm_close(other);
    assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad4,16,encrypted+1,31,out+1,16));
    assert(!hue_aes256_gcm_seal(k,NONCE(nonce),aad4,16,msg4,16,encrypted+1,31));
    hue_aes256_gcm_close(k);
}
static const uint8_t key5[32]={17,34,51,68,85,102,119,136,153,170,187,204,221,238,255,16,33,50,67,84,101,118,135,152,169,186,203,220,237,254,15,32};
static const uint8_t nonce5[12]={17,48,79,110,141,172,203,234,9,40,71,102};
static const uint8_t aad5[15]={17,76,135,194,253,56,115,174,233,36,95,154,213,16,75};
static const uint8_t msg5[17]={17,30,43,56,69,82,95,108,121,134,147,160,173,186,199,212,225};
static const uint8_t cipher5[33]={42,60,2,194,214,11,142,20,203,62,137,172,144,123,118,32,192,182,43,94,183,106,17,78,166,132,155,151,93,217,203,45,255};
static void test5(void){
    HueNonce nonce;memcpy(nonce.bytes,nonce5,12);
    void *k=hue_aes256_gcm_open(key5,32);assert(k);
    uint8_t encrypted[35],out[19];
    memset(encrypted,0xA5,sizeof encrypted);memset(out,0xA5,sizeof out);
    assert(hue_aes256_gcm_seal(k,NONCE(nonce),aad5,15,msg5,17,encrypted+1,33));
    assert(encrypted[0]==0xA5&&encrypted[34]==0xA5);
    assert(memcmp(encrypted+1,cipher5,33)==0);
    assert(hue_aes256_gcm_open_message(k,NONCE(nonce),aad5,15,encrypted+1,33,out+1,17));
    assert(memcmp(out+1,msg5,17)==0&&out[0]==0xA5&&out[18]==0xA5);
    for(unsigned byte=0;byte<16;++byte){
        encrypted[18+byte]^=1;memset(out,0xA5,sizeof out);
        assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad5,15,encrypted+1,33,out+1,17));
        for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
        encrypted[18+byte]^=1;
    }
    nonce.bytes[0]^=1;assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad5,15,encrypted+1,33,out+1,17));
    for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
    nonce.bytes[0]^=1;
    if(15) {
        uint8_t wrong_aad[15];memcpy(wrong_aad,aad5,15);wrong_aad[0]^=1;
        assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),wrong_aad,15,encrypted+1,33,out+1,17));
        for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
    }
    if(17) {
        encrypted[1]^=1;
        assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad5,15,encrypted+1,33,out+1,17));
        for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
        encrypted[1]^=1;
    }
    uint8_t wrong_key[32];memcpy(wrong_key,key5,32);wrong_key[0]^=1;
    void *other=hue_aes256_gcm_open(wrong_key,32);assert(other);
    assert(!hue_aes256_gcm_open_message(other,NONCE(nonce),aad5,15,encrypted+1,33,out+1,17));
    for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
    hue_aes256_gcm_close(other);
    assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad5,15,encrypted+1,32,out+1,17));
    assert(!hue_aes256_gcm_seal(k,NONCE(nonce),aad5,15,msg5,17,encrypted+1,32));
    hue_aes256_gcm_close(k);
}
static const uint8_t key6[32]={31,48,65,82,99,116,133,150,167,184,201,218,235,252,13,30,47,64,81,98,115,132,149,166,183,200,217,234,251,12,29,46};
static const uint8_t nonce6[12]={31,62,93,124,155,186,217,248,23,54,85,116};
static const uint8_t aad6[17]={31,90,149,208,11,70,129,188,247,50,109,168,227,30,89,148,207};
static const uint8_t msg6[31]={31,44,57,70,83,96,109,122,135,148,161,174,187,200,213,226,239,252,9,22,35,48,61,74,87,100,113,126,139,152,165};
static const uint8_t cipher6[47]={94,201,111,35,121,203,121,167,174,196,69,41,148,155,214,143,78,151,142,105,123,113,148,137,156,57,239,10,164,7,41,233,77,68,5,116,1,103,164,16,227,158,120,83,51,105,57};
static void test6(void){
    HueNonce nonce;memcpy(nonce.bytes,nonce6,12);
    void *k=hue_aes256_gcm_open(key6,32);assert(k);
    uint8_t encrypted[49],out[33];
    memset(encrypted,0xA5,sizeof encrypted);memset(out,0xA5,sizeof out);
    assert(hue_aes256_gcm_seal(k,NONCE(nonce),aad6,17,msg6,31,encrypted+1,47));
    assert(encrypted[0]==0xA5&&encrypted[48]==0xA5);
    assert(memcmp(encrypted+1,cipher6,47)==0);
    assert(hue_aes256_gcm_open_message(k,NONCE(nonce),aad6,17,encrypted+1,47,out+1,31));
    assert(memcmp(out+1,msg6,31)==0&&out[0]==0xA5&&out[32]==0xA5);
    for(unsigned byte=0;byte<16;++byte){
        encrypted[32+byte]^=1;memset(out,0xA5,sizeof out);
        assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad6,17,encrypted+1,47,out+1,31));
        for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
        encrypted[32+byte]^=1;
    }
    nonce.bytes[0]^=1;assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad6,17,encrypted+1,47,out+1,31));
    for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
    nonce.bytes[0]^=1;
    if(17) {
        uint8_t wrong_aad[17];memcpy(wrong_aad,aad6,17);wrong_aad[0]^=1;
        assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),wrong_aad,17,encrypted+1,47,out+1,31));
        for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
    }
    if(31) {
        encrypted[1]^=1;
        assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad6,17,encrypted+1,47,out+1,31));
        for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
        encrypted[1]^=1;
    }
    uint8_t wrong_key[32];memcpy(wrong_key,key6,32);wrong_key[0]^=1;
    void *other=hue_aes256_gcm_open(wrong_key,32);assert(other);
    assert(!hue_aes256_gcm_open_message(other,NONCE(nonce),aad6,17,encrypted+1,47,out+1,31));
    for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
    hue_aes256_gcm_close(other);
    assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad6,17,encrypted+1,46,out+1,31));
    assert(!hue_aes256_gcm_seal(k,NONCE(nonce),aad6,17,msg6,31,encrypted+1,46));
    hue_aes256_gcm_close(k);
}
static const uint8_t key7[32]={32,49,66,83,100,117,134,151,168,185,202,219,236,253,14,31,48,65,82,99,116,133,150,167,184,201,218,235,252,13,30,47};
static const uint8_t nonce7[12]={32,63,94,125,156,187,218,249,24,55,86,117};
static const uint8_t aad7[32]={32,91,150,209,12,71,130,189,248,51,110,169,228,31,90,149,208,11,70,129,188,247,50,109,168,227,30,89,148,207,10,69};
static const uint8_t msg7[32]={32,45,58,71,84,97,110,123,136,149,162,175,188,201,214,227,240,253,10,23,36,49,62,75,88,101,114,127,140,153,166,179};
static const uint8_t cipher7[48]={205,198,54,59,126,225,46,178,242,71,46,229,244,5,221,154,69,18,209,225,34,254,152,177,234,69,140,60,133,0,66,40,18,204,203,62,171,190,77,229,148,216,163,53,217,112,24,175};
static void test7(void){
    HueNonce nonce;memcpy(nonce.bytes,nonce7,12);
    void *k=hue_aes256_gcm_open(key7,32);assert(k);
    uint8_t encrypted[50],out[34];
    memset(encrypted,0xA5,sizeof encrypted);memset(out,0xA5,sizeof out);
    assert(hue_aes256_gcm_seal(k,NONCE(nonce),aad7,32,msg7,32,encrypted+1,48));
    assert(encrypted[0]==0xA5&&encrypted[49]==0xA5);
    assert(memcmp(encrypted+1,cipher7,48)==0);
    assert(hue_aes256_gcm_open_message(k,NONCE(nonce),aad7,32,encrypted+1,48,out+1,32));
    assert(memcmp(out+1,msg7,32)==0&&out[0]==0xA5&&out[33]==0xA5);
    for(unsigned byte=0;byte<16;++byte){
        encrypted[33+byte]^=1;memset(out,0xA5,sizeof out);
        assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad7,32,encrypted+1,48,out+1,32));
        for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
        encrypted[33+byte]^=1;
    }
    nonce.bytes[0]^=1;assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad7,32,encrypted+1,48,out+1,32));
    for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
    nonce.bytes[0]^=1;
    if(32) {
        uint8_t wrong_aad[32];memcpy(wrong_aad,aad7,32);wrong_aad[0]^=1;
        assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),wrong_aad,32,encrypted+1,48,out+1,32));
        for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
    }
    if(32) {
        encrypted[1]^=1;
        assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad7,32,encrypted+1,48,out+1,32));
        for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
        encrypted[1]^=1;
    }
    uint8_t wrong_key[32];memcpy(wrong_key,key7,32);wrong_key[0]^=1;
    void *other=hue_aes256_gcm_open(wrong_key,32);assert(other);
    assert(!hue_aes256_gcm_open_message(other,NONCE(nonce),aad7,32,encrypted+1,48,out+1,32));
    for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
    hue_aes256_gcm_close(other);
    assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad7,32,encrypted+1,47,out+1,32));
    assert(!hue_aes256_gcm_seal(k,NONCE(nonce),aad7,32,msg7,32,encrypted+1,47));
    hue_aes256_gcm_close(k);
}
static const uint8_t key8[32]={65,82,99,116,133,150,167,184,201,218,235,252,13,30,47,64,81,98,115,132,149,166,183,200,217,234,251,12,29,46,63,80};
static const uint8_t nonce8[12]={65,96,127,158,189,220,251,26,57,88,119,150};
static const uint8_t aad8[33]={65,124,183,242,45,104,163,222,25,84,143,202,5,64,123,182,241,44,103,162,221,24,83,142,201,4,63,122,181,240,43,102,161};
static const uint8_t msg8[65]={65,78,91,104,117,130,143,156,169,182,195,208,221,234,247,4,17,30,43,56,69,82,95,108,121,134,147,160,173,186,199,212,225,238,251,8,21,34,47,60,73,86,99,112,125,138,151,164,177,190,203,216,229,242,255,12,25,38,51,64,77,90,103,116,129};
static const uint8_t cipher8[81]={136,150,15,146,137,251,107,86,66,229,33,217,54,105,41,151,78,216,121,189,219,139,40,146,181,204,65,221,8,190,90,50,176,106,98,23,197,26,61,211,196,150,218,251,105,28,119,238,32,215,87,50,231,253,25,226,38,205,214,72,203,68,196,145,92,215,146,68,177,220,238,173,191,27,140,186,157,249,148,227,108};
static void test8(void){
    HueNonce nonce;memcpy(nonce.bytes,nonce8,12);
    void *k=hue_aes256_gcm_open(key8,32);assert(k);
    uint8_t encrypted[83],out[67];
    memset(encrypted,0xA5,sizeof encrypted);memset(out,0xA5,sizeof out);
    assert(hue_aes256_gcm_seal(k,NONCE(nonce),aad8,33,msg8,65,encrypted+1,81));
    assert(encrypted[0]==0xA5&&encrypted[82]==0xA5);
    assert(memcmp(encrypted+1,cipher8,81)==0);
    assert(hue_aes256_gcm_open_message(k,NONCE(nonce),aad8,33,encrypted+1,81,out+1,65));
    assert(memcmp(out+1,msg8,65)==0&&out[0]==0xA5&&out[66]==0xA5);
    for(unsigned byte=0;byte<16;++byte){
        encrypted[66+byte]^=1;memset(out,0xA5,sizeof out);
        assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad8,33,encrypted+1,81,out+1,65));
        for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
        encrypted[66+byte]^=1;
    }
    nonce.bytes[0]^=1;assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad8,33,encrypted+1,81,out+1,65));
    for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
    nonce.bytes[0]^=1;
    if(33) {
        uint8_t wrong_aad[33];memcpy(wrong_aad,aad8,33);wrong_aad[0]^=1;
        assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),wrong_aad,33,encrypted+1,81,out+1,65));
        for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
    }
    if(65) {
        encrypted[1]^=1;
        assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad8,33,encrypted+1,81,out+1,65));
        for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
        encrypted[1]^=1;
    }
    uint8_t wrong_key[32];memcpy(wrong_key,key8,32);wrong_key[0]^=1;
    void *other=hue_aes256_gcm_open(wrong_key,32);assert(other);
    assert(!hue_aes256_gcm_open_message(other,NONCE(nonce),aad8,33,encrypted+1,81,out+1,65));
    for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
    hue_aes256_gcm_close(other);
    assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad8,33,encrypted+1,80,out+1,65));
    assert(!hue_aes256_gcm_seal(k,NONCE(nonce),aad8,33,msg8,65,encrypted+1,80));
    hue_aes256_gcm_close(k);
}
static const uint8_t key9[32]={0,17,34,51,68,85,102,119,136,153,170,187,204,221,238,255,16,33,50,67,84,101,118,135,152,169,186,203,220,237,254,15};
static const uint8_t nonce9[12]={0,31,62,93,124,155,186,217,248,23,54,85};
static const uint8_t aad9[64]={0,59,118,177,236,39,98,157,216,19,78,137,196,255,58,117,176,235,38,97,156,215,18,77,136,195,254,57,116,175,234,37,96,155,214,17,76,135,194,253,56,115,174,233,36,95,154,213,16,75,134,193,252,55,114,173,232,35,94,153,212,15,74,133};
static const uint8_t msg9[256]={0,13,26,39,52,65,78,91,104,117,130,143,156,169,182,195,208,221,234,247,4,17,30,43,56,69,82,95,108,121,134,147,160,173,186,199,212,225,238,251,8,21,34,47,60,73,86,99,112,125,138,151,164,177,190,203,216,229,242,255,12,25,38,51,64,77,90,103,116,129,142,155,168,181,194,207,220,233,246,3,16,29,42,55,68,81,94,107,120,133,146,159,172,185,198,211,224,237,250,7,20,33,46,59,72,85,98,111,124,137,150,163,176,189,202,215,228,241,254,11,24,37,50,63,76,89,102,115,128,141,154,167,180,193,206,219,232,245,2,15,28,41,54,67,80,93,106,119,132,145,158,171,184,197,210,223,236,249,6,19,32,45,58,71,84,97,110,123,136,149,162,175,188,201,214,227,240,253,10,23,36,49,62,75,88,101,114,127,140,153,166,179,192,205,218,231,244,1,14,27,40,53,66,79,92,105,118,131,144,157,170,183,196,209,222,235,248,5,18,31,44,57,70,83,96,109,122,135,148,161,174,187,200,213,226,239,252,9,22,35,48,61,74,87,100,113,126,139,152,165,178,191,204,217,230,243};
static const uint8_t cipher9[272]={31,218,126,238,53,198,163,67,127,73,108,240,207,51,73,68,20,182,14,70,25,156,83,54,96,229,55,103,61,51,236,201,58,0,51,219,77,2,128,245,247,141,178,67,112,58,217,165,80,160,103,94,245,155,160,106,153,163,111,251,1,99,197,36,195,143,145,35,210,193,230,50,39,34,48,140,255,159,121,48,206,107,116,114,209,215,166,22,11,72,28,75,123,15,45,186,231,55,156,42,9,114,27,14,205,71,165,233,25,12,208,10,69,102,79,251,150,209,156,243,78,202,102,182,212,151,10,117,189,157,108,21,106,11,15,243,33,203,199,7,47,78,31,240,34,56,157,177,156,83,246,170,150,83,19,130,135,81,21,150,114,205,112,17,186,167,206,221,96,150,130,174,127,130,214,86,189,4,51,182,58,225,56,173,110,153,21,22,222,50,0,139,165,39,92,36,184,26,112,65,204,102,17,228,78,33,20,235,181,198,162,255,111,208,49,39,224,5,1,69,44,213,74,163,83,198,177,234,132,154,20,236,248,248,8,221,164,22,178,53,82,133,119,105,213,43,45,243,137,10,137,195,147,69,128,133,173,44,112,0,28,3,70,183,100,174,247,18,190,95,198,187};
static void test9(void){
    HueNonce nonce;memcpy(nonce.bytes,nonce9,12);
    void *k=hue_aes256_gcm_open(key9,32);assert(k);
    uint8_t encrypted[274],out[258];
    memset(encrypted,0xA5,sizeof encrypted);memset(out,0xA5,sizeof out);
    assert(hue_aes256_gcm_seal(k,NONCE(nonce),aad9,64,msg9,256,encrypted+1,272));
    assert(encrypted[0]==0xA5&&encrypted[273]==0xA5);
    assert(memcmp(encrypted+1,cipher9,272)==0);
    assert(hue_aes256_gcm_open_message(k,NONCE(nonce),aad9,64,encrypted+1,272,out+1,256));
    assert(memcmp(out+1,msg9,256)==0&&out[0]==0xA5&&out[257]==0xA5);
    for(unsigned byte=0;byte<16;++byte){
        encrypted[257+byte]^=1;memset(out,0xA5,sizeof out);
        assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad9,64,encrypted+1,272,out+1,256));
        for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
        encrypted[257+byte]^=1;
    }
    nonce.bytes[0]^=1;assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad9,64,encrypted+1,272,out+1,256));
    for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
    nonce.bytes[0]^=1;
    if(64) {
        uint8_t wrong_aad[64];memcpy(wrong_aad,aad9,64);wrong_aad[0]^=1;
        assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),wrong_aad,64,encrypted+1,272,out+1,256));
        for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
    }
    if(256) {
        encrypted[1]^=1;
        assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad9,64,encrypted+1,272,out+1,256));
        for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
        encrypted[1]^=1;
    }
    uint8_t wrong_key[32];memcpy(wrong_key,key9,32);wrong_key[0]^=1;
    void *other=hue_aes256_gcm_open(wrong_key,32);assert(other);
    assert(!hue_aes256_gcm_open_message(other,NONCE(nonce),aad9,64,encrypted+1,272,out+1,256));
    for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
    hue_aes256_gcm_close(other);
    assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad9,64,encrypted+1,271,out+1,256));
    assert(!hue_aes256_gcm_seal(k,NONCE(nonce),aad9,64,msg9,256,encrypted+1,271));
    hue_aes256_gcm_close(k);
}
int main(void){test0();test1();test2();test3();test4();test5();test6();test7();test8();test9();return 0;}