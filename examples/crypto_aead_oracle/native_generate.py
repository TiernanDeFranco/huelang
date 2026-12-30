from cryptography.hazmat.primitives.ciphers.aead import AESGCM
from pathlib import Path
p=Path(__file__).parent
def a(name,v):return f"static const uint8_t {name}[{max(len(v),1)}]={{"+(",".join(map(str,v)) if v else "0")+"};"
cases=[(bytes(32),bytes(12),b"",b""),(bytes(32),bytes(12),b"",bytes(16))]
cases += [(bytes((i*17+n)%256 for i in range(32)),bytes((i*31+n)%256 for i in range(12)),bytes((i*59+n)%256 for i in range(ad)),bytes((i*13+n)%256 for i in range(n))) for n,ad in ((1,0),(15,7),(16,16),(17,15),(31,17),(32,32),(65,33),(256,64))]
assert AESGCM(cases[0][0]).encrypt(cases[0][1],cases[0][3],cases[0][2]).hex()=="530f8afbc74536b9a963b4f1c4cb738b"
assert AESGCM(cases[1][0]).encrypt(cases[1][1],cases[1][3],cases[1][2]).hex()=="cea7403d4d606b6e074ec5d3baf39d18d0d1c8a799996bf0265b98b5d48ab919"
lines=['#include <assert.h>','#include "../../std/src/crypto/aead.c"',
    'static uint32_t word(const uint8_t *p){return (uint32_t)p[0]|((uint32_t)p[1]<<8)|((uint32_t)p[2]<<16)|((uint32_t)p[3]<<24);}',
    '#define NONCE(n) word((n).bytes),word((n).bytes+4),word((n).bytes+8)']
for i,(key,nonce,aad,plain) in enumerate(cases):
    cipher=AESGCM(key).encrypt(nonce,plain,aad);
    lines+= [a(f'key{i}',key), a(f'nonce{i}',nonce),a(f'aad{i}',aad),a(f'msg{i}',plain),a(f'cipher{i}',cipher)]
    lines.append(f'''static void test{i}(void){{
    HueNonce nonce;memcpy(nonce.bytes,nonce{i},12);
    void *k=hue_aes256_gcm_open(key{i},32);assert(k);
    uint8_t encrypted[{len(cipher)+2}],out[{len(plain)+2}];
    memset(encrypted,0xA5,sizeof encrypted);memset(out,0xA5,sizeof out);
    assert(hue_aes256_gcm_seal(k,NONCE(nonce),aad{i},{len(aad)},msg{i},{len(plain)},encrypted+1,{len(cipher)}));
    assert(encrypted[0]==0xA5&&encrypted[{len(cipher)+1}]==0xA5);
    assert(memcmp(encrypted+1,cipher{i},{len(cipher)})==0);
    assert(hue_aes256_gcm_open_message(k,NONCE(nonce),aad{i},{len(aad)},encrypted+1,{len(cipher)},out+1,{len(plain)}));
    assert(memcmp(out+1,msg{i},{len(plain)})==0&&out[0]==0xA5&&out[{len(plain)+1}]==0xA5);
    for(unsigned byte=0;byte<16;++byte){{
        encrypted[{len(plain)+1}+byte]^=1;memset(out,0xA5,sizeof out);
        assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad{i},{len(aad)},encrypted+1,{len(cipher)},out+1,{len(plain)}));
        for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
        encrypted[{len(plain)+1}+byte]^=1;
    }}
    nonce.bytes[0]^=1;assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad{i},{len(aad)},encrypted+1,{len(cipher)},out+1,{len(plain)}));
    for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
    nonce.bytes[0]^=1;
    if({len(aad)}) {{
        uint8_t wrong_aad[{max(len(aad),1)}];memcpy(wrong_aad,aad{i},{len(aad)});wrong_aad[0]^=1;
        assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),wrong_aad,{len(aad)},encrypted+1,{len(cipher)},out+1,{len(plain)}));
        for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
    }}
    if({len(plain)}) {{
        encrypted[1]^=1;
        assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad{i},{len(aad)},encrypted+1,{len(cipher)},out+1,{len(plain)}));
        for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
        encrypted[1]^=1;
    }}
    uint8_t wrong_key[32];memcpy(wrong_key,key{i},32);wrong_key[0]^=1;
    void *other=hue_aes256_gcm_open(wrong_key,32);assert(other);
    assert(!hue_aes256_gcm_open_message(other,NONCE(nonce),aad{i},{len(aad)},encrypted+1,{len(cipher)},out+1,{len(plain)}));
    for(unsigned j=0;j<sizeof out;++j)assert(out[j]==0xA5);
    hue_aes256_gcm_close(other);
    assert(!hue_aes256_gcm_open_message(k,NONCE(nonce),aad{i},{len(aad)},encrypted+1,{len(cipher)-1},out+1,{len(plain)}));
    assert(!hue_aes256_gcm_seal(k,NONCE(nonce),aad{i},{len(aad)},msg{i},{len(plain)},encrypted+1,{len(cipher)-1}));
    hue_aes256_gcm_close(k);
}}''')
lines.append("int main(void){"+ "".join(f"test{i}();" for i in range(len(cases)))+"return 0;}")
(p/"native_test.c").write_text("\n".join(lines))
print(len(cases),"cases, 16 single-byte tamper probes each")
