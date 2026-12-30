import hashlib
from pathlib import Path
from cryptography.hazmat.primitives.asymmetric.x25519 import X25519PrivateKey
from cryptography.hazmat.primitives.serialization import Encoding,PublicFormat
def arr(a):return "["+",".join(map(str,a))+"]"
lines=["use std::crypto::{blake2b,blake2b_keyed,x25519_public,x25519_shared};"]
calls=[]
for j,(n,k,w) in enumerate([(0,0,64),(1,0,32),(3,0,64),(127,0,32),(128,0,64),(129,0,17),(1024,0,64),(1,1,1),(0,64,32),(64,32,64),(127,63,17),(128,64,32),(129,1,16),(1024,64,64)]):
    data=b"abc" if n==3 else bytes((i*71+11)%256 for i in range(n))
    key=bytes((i*13+7)%256 for i in range(k))
    expected=hashlib.blake2b(data,digest_size=w,key=key).digest()
    calls.append(f"hash_{j}")
    invoke=f"blake2b(msg[0..{n}],&mut digest)" if not k else f"blake2b_keyed(&key,msg[0..{n}],&mut digest)"
    keyline=f"    let key:[u8;{k}]={arr(key)};" if k else ""
    lines.append(f"""fn hash_{j}()->bool {{
    let msg:[u8;{max(n,1)}]={arr(data or bytes(1))};
{keyline}
    let expected:[u8;{w}]={arr(expected)};
    let z:u8=0;let mut digest:[u8;{w}]=[z;{w}];
    if !{invoke}{{return false;}}
    for i in 0..{w}{{if digest[i]!=expected[i]{{return false;}}}}
    true
}}""")
lines.append("""fn reject_lengths()->bool {
    let z:u8=0;let guard:u8=165;
    let key:[u8;65]=[z;65];let msg:[u8;3]=[97,98,99];
    let mut out:[u8;65]=[guard;65];
    if blake2b(&msg,&mut out)||blake2b(&msg,out[0..0])||
       blake2b_keyed(&key,&msg,out[0..32])||blake2b_keyed(key[0..0],&msg,out[0..32]){return false;}
    for i in 0..65{if out[i]!=guard{return false;}}
    true
}""");calls.append("reject_lengths")
alice=bytes.fromhex("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a")
bob=bytes.fromhex("5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb")
pairs=[(alice,bob)]+[(hashlib.sha256(f"public vector A{j}".encode()).digest(),hashlib.sha256(f"public vector B{j}".encode()).digest()) for j in range(8)]
for j,(a,b) in enumerate(pairs):
    ap=X25519PrivateKey.from_private_bytes(a);bp=X25519PrivateKey.from_private_bytes(b)
    pa=ap.public_key().public_bytes(Encoding.Raw,PublicFormat.Raw);pb=bp.public_key().public_bytes(Encoding.Raw,PublicFormat.Raw)
    shared=ap.exchange(bp.public_key())
    if j==0:
        assert pa.hex()=="8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a"
        assert pb.hex()=="de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f"
        assert shared.hex()=="4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742"
    calls.append(f"pair_{j}")
    lines.append(f"""fn pair_{j}()->bool {{
    let a:[u8;32]={arr(a)};let b:[u8;32]={arr(b)};
    let pa:[u8;32]={arr(pa)};let pb:[u8;32]={arr(pb)};let expected:[u8;32]={arr(shared)};
    let oa=x25519_public(&a);let ob=x25519_public(&b);
    let sa=x25519_shared(&a,&pb);let sb=x25519_shared(&b,&pa);
    if oa==None||ob==None||sa==None||sb==None{{return false;}}
    let oa=oa.inner();let ob=ob.inner();let sa=sa.inner();let sb=sb.inner();
    for i in 0..32{{if oa[i]!=pa[i]||ob[i]!=pb[i]||sa[i]!=expected[i]||sb[i]!=expected[i]{{return false;}}}}
    true
}}""")
peers=[bytes(32),bytes([1])+bytes(31),(2**255-19).to_bytes(32,"little"),(2**255-18).to_bytes(32,"little")]
for j,peer in enumerate(peers):
    calls.append(f"reject_peer_{j}")
    lines.append(f"""fn reject_peer_{j}()->bool{{let secret:[u8;32]={arr(alice)};let peer:[u8;32]={arr(peer)};x25519_shared(&secret,&peer)==None}}""")
lines.append("fn main()->i32{")
for i,name in enumerate(calls,1):lines.append(f"    if !{name}(){{return {i};}}")
lines.append("    0\n}")
Path(__file__).with_name("main.hue").write_text("\n".join(lines)+"\n")
