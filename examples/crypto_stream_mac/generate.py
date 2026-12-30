import hashlib,hmac
from pathlib import Path
def arr(a):return "["+",".join(map(str,a))+"]"
lines=["use std::crypto::{hmac_sha256,hmac_sha512,verify_hmac_sha256,verify_hmac_sha512,hmac_sha256_begin,hmac_sha512_begin,sha256_begin,hash_update,hash_finish,hash_close,hmac_finish_verify};"]
calls=[]
cases=[(b"",b""),(b"",b"abc"),(b"abc",b""),(b"\x0b"*20,b"Hi There"),(b"Jefe",b"what do ya want for nothing?"),(b"\xaa"*131,b"Test Using Larger Than Block-Size Key - Hash Key First")]
for n,k in [(63,64),(64,65),(111,127),(112,128),(128,129),(1024,200)]:
    cases.append((bytes((i*13+7)%256 for i in range(k)),bytes((i*71+11)%256 for i in range(n))))
for alg,width in [("sha256",32),("sha512",64)]:
    for j,(key,data) in enumerate(cases):
        digest=hmac.new(key,data,alg).digest()
        name=f"mac_{alg}_{j}";calls.append(name)
        n=len(data);k=len(key);mid=n//2
        lines.append(f"""@fn {name}()->bool {{
    let key:[u8;{max(k,1)}]={arr(key or bytes(1))};
    let msg:[u8;{max(n,1)}]={arr(data or bytes(1))};
    let expected:[u8;{width}]={arr(digest)};
    let z:u8=0;let mut actual:[u8;{width}]=[z;{width}];
    let h=hmac_{alg}_begin@(key[0..{k}]);
    if h.is_null(){{return false;}}
    let a=hash_update@(h,msg[0..{mid}]);
    let b=hash_update@(h,msg[{mid}..{n}]);
    let c=hash_finish@(h,&mut actual);
    let terminal=hash_update@(h,msg[0..0]);
    hash_close(h);
    if !a||!b||!c||terminal{{return false;}}
    let one=hmac_{alg}@(key[0..{k}],msg[0..{n}]);
    if one==None{{return false;}}
    let one=one.inner();
    for i in 0..{width}{{if actual[i]!=expected[i]||one[i]!=expected[i]{{return false;}}}}
    let verify=verify_hmac_{alg}@(key[0..{k}],msg[0..{n}],&expected);
    if verify==None||!verify.inner(){{return false;}}
    let h2=hmac_{alg}_begin@(key[0..{k}]);
    if h2.is_null(){{return false;}}
    let a2=hash_update@(h2,msg[0..{n}]);
    let invalid=hmac_finish_verify@(h2,expected[0..{width-1}]);
    let right=hmac_finish_verify@(h2,&expected);
    let twice=hmac_finish_verify@(h2,&expected);
    hash_close(h2);
    if !a2||invalid!=None||twice!=None||right==None{{return false;}}
    right.inner()
}}""")
    key,msg=cases[3];digest=hmac.new(key,msg,alg).digest()
    name=f"tampered_{alg}";calls.append(name)
    lines.append(f"""@fn {name}()->bool {{
    let key:[u8;{len(key)}]={arr(key)};
    let msg:[u8;{len(msg)}]={arr(msg)};
    let expected:[u8;{width}]={arr(digest)};
    for i in 0..{width} {{
        let mut tag=expected;
        tag[i]=tag[i].bit_xor(1);
        let h=hmac_{alg}_begin@(&key);
        if h.is_null(){{return false;}}
        let a=hash_update@(h,&msg);
        let v=hmac_finish_verify@(h,&tag);
        hash_close(h);
        if !a||v==None||v.inner(){{return false;}}
    }}
    true
}}""")
lines.append("""@fn wrong_mode()->bool {
    let z:u8=0;let tag:[u8;32]=[z;32];
    let h=sha256_begin@();if h.is_null(){return false;}
    let v=hmac_finish_verify@(h,&tag);
    hash_close(h);v==None
}""");calls.append("wrong_mode")
lines.append("@fn main()->i32{")
for i,name in enumerate(calls,1):lines.append(f"    if !{name}@(){{return {i};}}")
lines.append("    0\n}")
Path(__file__).with_name("main.hue").write_text("\n".join(lines)+"\n")
