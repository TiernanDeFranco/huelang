import nacl.bindings,hashlib
from pathlib import Path
def arr(a):return "["+",".join(map(str,a))+"]"
lines=["use std::crypto::aead::{xchacha20_poly1305_seal,xchacha20_poly1305_open}; use std::crypto::blake2b;"]
lines.append("fn same(a:&[u8],b:&[u8])->bool{if a.len()!=b.len(){return false;}let z:u8=0;let mut x:[u8;32]=[z;32];let mut y:[u8;32]=[z;32];if !blake2b(a,&mut x)||!blake2b(b,&mut y){return false;}for i in 0..32{if x[i]!=y[i]{return false;}}true}")
lines.append("fn guarded(a:&[u8],eh:&[u8;32])->bool{let z:u8=0;let mut x:[u8;32]=[z;32];if !blake2b(a,&mut x){return false;}for i in 0..32{if x[i]!=eh[i]{return false;}}true}")
calls=[]
for j,(n,an) in enumerate([(0,0),(0,13),(1,0),(15,13),(16,16),(17,17),(63,1),(64,16),(65,17),(256,31),(1024,64)]):
    key=bytes((i*13+j*29+7)%256 for i in range(32));nonce=bytes((i*41+j*7+5)%256 for i in range(24));data=bytes((i*71+11)%256 for i in range(n));aad=bytes((i*17+j)%256 for i in range(an))
    expected=nacl.bindings.crypto_aead_xchacha20poly1305_ietf_encrypt(data,aad,nonce,key)
    calls.append(f"case_{j}")
    lines.append(f"""fn case_{j}()->bool {{
    let key:[u8;32]={arr(key)};let nonce:[u8;24]={arr(nonce)};
    let data:[u8;{max(n,1)}]={arr(data or bytes(1))};let aad:[u8;{max(an,1)}]={arr(aad or bytes(1))};
    let expected:[u8;{n+16}]={arr(expected)};
    let guard:u8=165;
    let rejected_hash:[u8;32]={arr(hashlib.blake2b(bytes([165])*max(n,1),digest_size=32).digest())};
    let short_hash:[u8;32]={arr(hashlib.blake2b(bytes([165])*(n+15),digest_size=32).digest())};
    let mut sealed:[u8;{n+16}]=[guard;{n+16}];let mut opened:[u8;{max(n,1)}]=[guard;{max(n,1)}];
    if !xchacha20_poly1305_seal(&key,&nonce,aad[0..{an}],data[0..{n}],&mut sealed){{return false;}}
    if !same(&sealed,&expected){{return false;}}
    if !xchacha20_poly1305_open(&key,&nonce,aad[0..{an}],&sealed,opened[0..{n}]){{return false;}}
    if !same(opened[0..{n}],data[0..{n}]){{return false;}}
    let mut rejected:[u8;{max(n,1)}]=[guard;{max(n,1)}];
    let mut bad=sealed;bad[{n+j%16}]=bad[{n+j%16}].bit_xor(1);
    if xchacha20_poly1305_open(&key,&nonce,aad[0..{an}],&bad,rejected[0..{n}]){{return false;}}
    if !guarded(&rejected,&rejected_hash){{return false;}}
    let mut wrong_key=key;wrong_key[0]=wrong_key[0].bit_xor(1);
    let mut wrong_nonce=nonce;wrong_nonce[0]=wrong_nonce[0].bit_xor(1);
    if xchacha20_poly1305_open(&wrong_key,&nonce,aad[0..{an}],&sealed,rejected[0..{n}])||
        xchacha20_poly1305_open(&key,&wrong_nonce,aad[0..{an}],&sealed,rejected[0..{n}]){{return false;}}
    if xchacha20_poly1305_open(key[0..31],&nonce,aad[0..{an}],&sealed,rejected[0..{n}])||
        xchacha20_poly1305_open(&key,nonce[0..23],aad[0..{an}],&sealed,rejected[0..{n}]){{return false;}}
    {f'let mut wrong_aad=aad;wrong_aad[0]=wrong_aad[0].bit_xor(1);if xchacha20_poly1305_open(&key,&nonce,&wrong_aad,&sealed,rejected[0..{n}]){{return false;}}' if an else ''}
    {f'let mut wrong_cipher=sealed;wrong_cipher[0]=wrong_cipher[0].bit_xor(1);if xchacha20_poly1305_open(&key,&nonce,aad[0..{an}],&wrong_cipher,rejected[0..{n}]){{return false;}}' if n else ''}
    if !guarded(&rejected,&rejected_hash){{return false;}}
    let mut too_short:[u8;{n+15}]=[guard;{n+15}];
    if xchacha20_poly1305_seal(&key,&nonce,aad[0..{an}],data[0..{n}],&mut too_short){{return false;}}
    if !guarded(&too_short,&short_hash){{return false;}}
    true
}}""")
lines.append("fn main()->i32{")
for i,name in enumerate(calls,1):lines.append(f"    if !{name}(){{return {i};}}")
lines.append("    0\n}")
Path(__file__).with_name("main.hue").write_text("\n".join(lines)+"\n")


