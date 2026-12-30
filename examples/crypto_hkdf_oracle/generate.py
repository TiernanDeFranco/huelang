"""RFC 5869 SHA-256 extract/expand, independent Python HMAC oracle."""
import hashlib,hmac,pathlib
root=pathlib.Path(__file__).parent
def extract(salt,ikm):return hmac.digest(salt or bytes(32),ikm,"sha256")
def expand(prk,info,n):
    t=b"";out=bytearray()
    for i in range(1,(n+31)//32+1):
        t=hmac.digest(prk,t+info+bytes([i]),"sha256");out.extend(t)
    return bytes(out[:n])
rfc=[
    (bytes(range(13)),bytes([11])*22,bytes(range(240,250)),42),
    (bytes(range(96,176)),bytes(range(80)),bytes(range(176,256)),82),
    (b"",bytes([11])*22,b"",42)
]
assert extract(rfc[0][0],rfc[0][1]).hex()=="077709362c2e32df0ddc3f0dc47bba6390b6c73bb50f9c3122ec844ad7c2b3e5"
assert expand(extract(rfc[0][0],rfc[0][1]),rfc[0][2],42).hex()=="3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865"
assert extract(rfc[1][0],rfc[1][1]).hex()=="06a6b88c5853361a06104c9ceb35b45cef760014904671014a193f40c15fc244"
assert extract(rfc[2][0],rfc[2][1]).hex()=="19ef24a32c717b167f33a91d6f648bdf96596776afdb6377ac434c1c293ccb04"
def arr(name,v):
    x=v or b"\x00"
    return f"let {name}:[u8;{len(x)}]=[{','.join(map(str,x))}];"
def ref(name,v):return f"&{name}" if v else f"{name}[0..0]"
cases=rfc+[(b"salt",b"secret",b"context",n) for n in (0,1,31,32,33,64,65,256,4093,4094)]
cases += [(b"",b"",b"",32),(b"salt",b"secret",bytes(i%256 for i in range(1024)),64)]
lines=["use std::crypto::{sha256,hkdf_extract_sha256,hkdf_expand_sha256};",
       "fn equal(a:&[u8;32],b:&[u8;32])->bool{let mut i:usize=0;while i<32{if a[i]!=b[i]{return false;}i+=1;}true}"]
names=[]
for i,(salt,ikm,info,n) in enumerate(cases):
    name=f"case_{i}"; names.append(name);prk=extract(salt,ikm);expected=hashlib.sha256(expand(prk,info,n)).digest()
    lines.append(f"@fn {name}()->bool{{{arr('salt',salt)}{arr('ikm',ikm)}{arr('info',info)}{arr('expected_prk',prk)}{arr('digest',expected)}"
        f"let got=hkdf_extract_sha256@({ref('salt',salt)},{ref('ikm',ikm)});if got==None{{return false;}}let prk=got.inner();if !equal(&prk,&expected_prk){{return false;}}"
        f"let guard:u8=165;let mut output:[u8;{n+2}]=[guard;{n+2}];"
        f"if !hkdf_expand_sha256@(&prk,{ref('info',info)},output[1..{n+1}]){{return false;}}"
        f"if output[0]!=guard||output[{n+1}]!=guard{{return false;}}let hash=sha256@(output[1..{n+1}]);if hash==None{{return false;}}let value=hash.inner();equal(&value,&digest)}}")
for i,(p_len,info_len,n) in enumerate(((31,0,32),(33,1,32),(32,1025,32),(0,0,32))):
    name=f"invalid_{i}"; names.append(name);expected=hashlib.sha256(bytes([165])*n).digest()
    lines.append(f"@fn {name}()->bool{{let zero:u8=0;let prk:[u8;{max(p_len,1)}]=[zero;{max(p_len,1)}];let info:[u8;{max(info_len,1)}]=[zero;{max(info_len,1)}];let guard:u8=165;let mut out:[u8;{n}]=[guard;{n}];{arr('digest',expected)}"
                 f"if hkdf_expand_sha256@(prk[0..{p_len}],info[0..{info_len}],&mut out){{return false;}}let hash=sha256@(&out);if hash==None{{return false;}}let value=hash.inner();equal(&value,&digest)}}")
lines.append("@fn main()->i32{")
for i,name in enumerate(names,1):lines.append(f"if !{name}@(){{return {i};}}")
lines.append("0}")
(root/"main.hue").write_text("\n".join(lines)+"\n")
print(f"{len(cases)} extraction/expansion, {len(names)-len(cases)} refusal cases")

# Fixed inline Hue arrays currently cap at 4096. Test the complete RFC
# output cap through the actual native boundary using an independent digest.
prk=extract(b"salt",b"secret")
full=expand(prk,b"context",8160)
def c_array(name, data):
    return "static const uint8_t "+name+"[32]={"+",".join(map(str,data))+"};\n"
(root/"max_vectors.h").write_text(c_array("expected_prk",prk)+
    c_array("digest_8160",hashlib.sha256(full).digest())+
    c_array("digest_8159",hashlib.sha256(full[:-1]).digest()))
