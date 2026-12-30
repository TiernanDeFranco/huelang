"""Generate reproducible public SHA-256/HMAC correctness fixtures.
Python's independent hashlib/hmac implementation supplies expected bytes;
RFC 4231 cases 1 and 2 and NIST abc digest are cross-checked explicitly."""
import hashlib,hmac,pathlib
root=pathlib.Path(__file__).parent
def arr(name, value):
    actual=value or b"\x00"
    return f"let {name}:[u8;{len(actual)}]=[{','.join(map(str,actual))}];"
def ref(name,value): return f"&{name}" if value else f"{name}[0..0]"
messages=[b"",b"a",b"abc",b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"]
messages += [bytes((i*71+11)%256 for i in range(n)) for n in (55,56,63,64,65,127,128,129,256,1024)]
pairs=[(bytes([11])*20,b"Hi There"),(b"Jefe",b"what do ya want for nothing?"),
       (bytes([170])*20,bytes([221])*50),(bytes(range(1,26)),bytes([205])*50),
       (bytes([170])*131,b"Test Using Larger Than Block-Size Key - Hash Key First"),
       (bytes([170])*131,b"This is a test using a larger than block-size key and a larger than block-size data. The key needs to be hashed before being used by the HMAC algorithm."),
       (b"",b""),(b"",b"abc"),(b"abc",b""),(b"abc",b"abc")]
pairs += [(bytes((i*13+7)%256 for i in range(n)),bytes((i*71+11)%256 for i in range(65+n))) for n in (63,64,65,127,128,129)]
assert hashlib.sha256(b"abc").hexdigest()=="ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
assert hmac.digest(*pairs[0],"sha256").hex()=="b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
assert hmac.digest(*pairs[1],"sha256").hex()=="5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
lines=["use std::crypto::{fill,sha256,hmac_sha256,verify_hmac_sha256};",
       "fn equal(a:&[u8;32],b:&[u8;32])->bool {let mut i:usize=0;while i<32{if a[i]!=b[i]{return false;}i+=1;}true}"]
names=[]
for i,msg in enumerate(messages):
    name=f"sha_{i}"; names.append(name)
    lines.append(f"@fn {name}()->bool{{{arr('msg',msg)}{arr('expected',hashlib.sha256(msg).digest())}"
                 f"let result=sha256@({ref('msg',msg)});if result==None{{return false;}}let value=result.inner();equal(&value,&expected)}}")
for i,(key,msg) in enumerate(pairs):
    name=f"mac_{i}";names.append(name); expected=hmac.digest(key,msg,"sha256")
    lines.append(f"@fn {name}()->bool{{{arr('key',key)}{arr('msg',msg)}{arr('expected',expected)}"
                 f"let result=hmac_sha256@({ref('key',key)},{ref('msg',msg)});if result==None{{return false;}}"
                 f"let checked=verify_hmac_sha256@({ref('key',key)},{ref('msg',msg)},&expected);"
                 f"let value=result.inner();equal(&value,&expected)&&checked!=None&&checked.inner()}}")
# Verify tag mismatch for every byte position against the same RFC 4231 case.
key,msg=pairs[0];tag=hmac.digest(key,msg,"sha256")
for i in range(32):
    altered=bytearray(tag);altered[i]^=1
    name=f"tamper_{i}";names.append(name)
    lines.append(f"@fn {name}()->bool{{{arr('key',key)}{arr('msg',msg)}{arr('tag',altered)}"
                 f"let checked=verify_hmac_sha256@(&key,&msg,&tag);checked!=None&&!checked.inner()}}")
name="alias_mac"; names.append(name)
lines.append(f"@fn {name}()->bool{{{arr('msg',b'abc')}{arr('expected',hmac.digest(b'abc',b'abc','sha256'))}let out=hmac_sha256@(&msg,&msg);if out==None{{return false;}}let value=out.inner();equal(&value,&expected)}}")
lines.append("""@fn rng()->bool {
    let guard:u8=167;let mut bytes:[u8;66]=[guard;66];
    if !fill@(bytes[0..0]) || bytes[0]!=guard{return false;}
    if !fill@(bytes[1..65]) {return false;}
    if bytes[0]!=guard || bytes[65]!=guard{return false;}
    // This checks the buffer was not constant; it is not a statistical RNG certification.
    let mut changed=false;let mut i:usize=1;
    while i<65 { if bytes[i]!=guard{changed=true;};i+=1; }
    changed
}""")
names.append("rng")
lines.append("@fn main()->i32{")
for i,n in enumerate(names,1): lines.append(f"if !{n}@(){{return {i};}}")
lines.append("0}")
(root/"main.hue").write_text("\n".join(lines)+"\n")
print(f"{len(messages)} SHA, {len(pairs)} HMAC/tag match, 32 tag mismatch, alias and RNG")
