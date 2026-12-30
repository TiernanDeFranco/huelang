"""Generate native provider-independent AES-256-GCM test vectors.
Python cryptography supplies expected ciphertext+tag; two NIST zero vectors
are cross-checked. Fixed keys/nonces are public test data, never production."""
from cryptography.hazmat.primitives.ciphers.aead import AESGCM
from pathlib import Path
import hashlib
root=Path(__file__).parent
cases=[(bytes(32),bytes(12),b"",b""),(bytes(32),bytes(12),b"",bytes(16))]
cases += [(bytes((i*17+n)%256 for i in range(32)),bytes((i*31+n)%256 for i in range(12)),bytes((i*59+n)%256 for i in range(ad)),bytes((i*13+n)%256 for i in range(n))) for n,ad in ((1,0),(15,7),(16,16),(17,15),(31,17),(32,32),(65,33),(256,64))]
assert AESGCM(cases[0][0]).encrypt(cases[0][1],cases[0][3],cases[0][2]).hex()=="530f8afbc74536b9a963b4f1c4cb738b"
assert AESGCM(cases[1][0]).encrypt(cases[1][1],cases[1][3],cases[1][2]).hex()=="cea7403d4d606b6e074ec5d3baf39d18d0d1c8a799996bf0265b98b5d48ab919"
def arr(name,value):
    v=value or b"\x00";return f"let {name}:[u8;{len(v)}]=[{','.join(map(str,v))}];"
def ref(name,v): return f"&{name}" if v else f"{name}[0..0]"
lines=['use std::crypto::aead::{GcmNonce,aes256_gcm_key,aes256_gcm_close,aes256_gcm_seal,aes256_gcm_open};',
       'use std::crypto::sha256;',
       'fn equal(a:&[u8;32],b:&[u8;32])->bool{let mut i:usize=0;while i<32{if a[i]!=b[i]{return false;}i+=1;}true}',
       '@fn same(a:&[u8],digest:&[u8;32])->bool{let got=sha256@(a);if got==None{return false;}let v=got.inner();equal(&v,digest)}']
names=[]
for i,(key,nonce,aad,plain) in enumerate(cases):
    name=f"case_{i}";names.append(name);cipher=AESGCM(key).encrypt(nonce,plain,aad)
    wrong=bytearray(cipher);wrong[-1]^=1
    wrong_nonce=bytearray(nonce);wrong_nonce[0]^=1
    n=len(plain);m=len(cipher)
    lines += [f'@fn {name}()->bool{{{arr("key",key)}{arr("nonce_bytes",nonce)}{arr("aad",aad)}{arr("msg",plain)}{arr("expected",cipher)}{arr("wrong",wrong)}{arr("wrong_nonce_bytes",wrong_nonce)}{arr("msg_digest",hashlib.sha256(plain).digest())}{arr("cipher_digest",hashlib.sha256(cipher).digest())}',
        f'let nonce=GcmNonce{{bytes:nonce_bytes}};let wrong_nonce=GcmNonce{{bytes:wrong_nonce_bytes}};let guard:u8=165;let mut encrypted:[u8;{m+2}]=[guard;{m+2}];let mut out:[u8;{n+2}]=[guard;{n+2}];',
        'let k=aes256_gcm_key@(&key);if k.is_null(){return false;}',
        f'let ok=aes256_gcm_seal@(k,nonce,{ref("aad",aad)},{ref("msg",plain)},encrypted[1..{m+1}]);',
        f'let opened=aes256_gcm_open@(k,nonce,{ref("aad",aad)},encrypted[1..{m+1}],out[1..{n+1}]);',
        f'let plaintext_ok=same@(out[1..{n+1}],&msg_digest);',
        f'let rejected=aes256_gcm_open@(k,nonce,{ref("aad",aad)},&wrong,out[1..{n+1}]);',
        f'let rejected_nonce=aes256_gcm_open@(k,wrong_nonce,{ref("aad",aad)},&expected,out[1..{n+1}]);',
        'aes256_gcm_close(k);',
        f'ok&&opened&&plaintext_ok&&!rejected&&!rejected_nonce&&same@(out[1..{n+1}],&msg_digest)&&same@(encrypted[1..{m+1}],&cipher_digest)&&encrypted[0]==guard&&encrypted[{m+1}]==guard&&out[0]==guard&&out[{n+1}]==guard}}']
lines.append('@fn main()->i32{')
for i,name in enumerate(names,1):lines.append(f'if !{name}@(){{return {i};}}')
lines.append('0}')
(root/'main.hue').write_text('\n'.join(lines)+'\n')
print(len(cases),'AES-256-GCM seal/open + two rejection probes per case')
