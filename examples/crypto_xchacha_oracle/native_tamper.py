from pathlib import Path
import ctypes as c, sys
from nacl.bindings import crypto_aead_xchacha20poly1305_ietf_encrypt as enc
dll=c.CDLL(str(Path(sys.argv[1]).resolve(strict=True)))
seal=dll.hue_crypto_xchacha_seal
open_=dll.hue_crypto_xchacha_open
for f in [seal,open_]:
    f.argtypes=[c.c_void_p,c.c_uint64]*5
    f.restype=c.c_uint8
def mutate(b,i):
    x=bytearray(b);x[i]^=1;return bytes(x)
def apply(f,inputs,cap,expected=None):
    backing=(c.c_ubyte*(cap+2))(*([165]*(cap+2)))
    args=[]
    for x in inputs:args.extend([x,len(x)])
    success=f(*args,c.byref(backing,1),cap)
    actual=bytes(backing);assert actual[0]==actual[-1]==165
    if expected is None:assert success==0 and actual==bytes([165])*(cap+2)
    else:assert success==1 and actual[1:-1]==expected
count=0
for j,(n,an) in enumerate([(0,0),(0,13),(1,0),(15,13),(16,16),(17,17),(63,1),(64,16),(65,17),(256,31),(1024,64)]):
    key=bytes((i*13+j*29+7)%256 for i in range(32));nonce=bytes((i*41+j*7+5)%256 for i in range(24));data=bytes((i*71+11)%256 for i in range(n));aad=bytes((i*17+j)%256 for i in range(an))
    expected=enc(data,aad,nonce,key)
    apply(seal,[key,nonce,aad,data],n+16,expected)
    apply(open_,[key,nonce,aad,expected],n,data)
    for i in range(16):
        apply(open_,[key,nonce,aad,mutate(expected,n+i)],n);count+=1
    apply(open_,[mutate(key,0),nonce,aad,expected],n)
    apply(open_,[key,mutate(nonce,0),aad,expected],n)
    if n:apply(open_,[key,nonce,aad,mutate(expected,0)],n)
    if an:apply(open_,[key,nonce,mutate(aad,0),expected],n)
    apply(seal,[key,nonce,aad,data],n+15)
    apply(open_,[key,nonce,aad,expected],n+1)
print(f"PASS native XChaCha byte-exact libsodium wire format, {count} tag-byte modifications, wrong key/nonce/AAD/cipher/size, unchanged output and outer sentinels")

