import hashlib
from pathlib import Path
def arr(a):return "["+",".join(map(str,a))+"]"
lines=["use std::crypto::{sha256,sha512,sha256_begin,sha512_begin,hash_update,hash_finish,hash_close};"]
calls=[]
for alg,width in [("sha256",32),("sha512",64)]:
    for n in [0,1,3,55,56,63,64,65,111,112,127,128,129,1024]:
        data=(b"abc" if n==3 else bytes((i*71+11)%256 for i in range(n)))
        expected=hashlib.new(alg,data).digest()
        name=f"{alg}_{n}"
        calls.append(name)
        mid=n//2
        lines.append(f"""@fn {name}()->bool {{
    let msg:[u8;{max(n,1)}]={arr(data or bytes(1))};
    let expected:[u8;{width}]={arr(expected)};
    let guard:u8=165;
    let mut digest:[u8;{width}]=[guard;{width}];
    let mut wrong:[u8;{width-1}]=[guard;{width-1}];
    let h={alg}_begin@();
    if h.is_null(){{return false;}}
    let a=hash_update@(h,msg[0..{mid}]);
    let empty=hash_update@(h,msg[0..0]);
    let b=hash_update@(h,msg[{mid}..{n}]);
    let wrong_size=hash_finish@(h,&mut wrong);
    let c=hash_finish@(h,&mut digest);
    let d=hash_update@(h,msg[0..0]);
    let mut after:[u8;{width}]=[guard;{width}];
    let repeated=hash_finish@(h,&mut after);
    hash_close(h);
    if !a||!b||!c||!empty||d||wrong_size||repeated{{return false;}}
    for i in 0..{width-1}{{if wrong[i]!=guard{{return false;}}}}
    let result={alg}@(msg[0..{n}]);
    if result==None{{return false;}}
    let value=result.inner();
    for i in 0..{width}{{if digest[i]!=expected[i]||value[i]!=expected[i]||after[i]!=guard{{return false;}}}}
    true
}}""")
lines.append("@fn main()->i32{")
for i,name in enumerate(calls,1):lines.append(f"    if !{name}@(){{return {i};}}")
lines.append("    0\n}")
Path(__file__).with_name("main.hue").write_text("\n".join(lines)+"\n")


