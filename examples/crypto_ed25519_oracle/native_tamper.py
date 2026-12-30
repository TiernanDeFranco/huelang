import ctypes as C,json,sys,hashlib
from pathlib import Path
from nacl.bindings import crypto_core_ed25519_add,crypto_core_ed25519_is_valid_point
lib=C.CDLL(sys.argv[1]); U=C.c_uint64; P=C.c_void_p
for name,n in [('public',4),('sign',6),('verify',6)]:
 f=getattr(lib,'hue_crypto_ed25519_'+name);f.argtypes=[P,U]*(n//2);f.restype=C.c_uint8
point=lib.hue_crypto_ed25519_point_valid;point.argtypes=[P];point.restype=C.c_int
cases=json.loads(Path(__file__).with_name('vectors.json').read_text()); count=0
ident=bytes([1])+bytes(31); zero=bytes(32); order2=(2**255-20).to_bytes(32,'little');order4=zero
L=2**252+27742317777372353535851937790883648493
for c in cases:
 seed,msg,pk,sig=map(bytes.fromhex,(c['seed'],c['message'],c['public'],c['signature']))
 out=C.create_string_buffer(b'\xa5'*66,66);dst=C.byref(out,1)
 assert lib.hue_crypto_ed25519_public(seed,32,dst,32)==1 and out.raw[1:33]==pk and out.raw[0]==165 and out.raw[33:]==b'\xa5'*33
 out.raw=b'\xa5'*66
 assert lib.hue_crypto_ed25519_sign(seed,32,msg,len(msg),dst,64)==1 and out.raw[1:65]==sig and out.raw[0]==out.raw[65]==165
 assert point(pk) and point(sig[:32]);assert lib.hue_crypto_ed25519_verify(pk,32,msg,len(msg),sig,64)==1
 for i in range(64):
  changed=bytearray(sig);changed[i]^=1
  assert not lib.hue_crypto_ed25519_verify(pk,32,msg,len(msg),bytes(changed),64);count+=1
 assert not lib.hue_crypto_ed25519_verify(pk,32,msg+b'\0',len(msg)+1,sig,64)
 assert not lib.hue_crypto_ed25519_verify(pk,32,msg,len(msg),sig[:32]+L.to_bytes(32,'little'),64)
 mixed=crypto_core_ed25519_add(pk,order2);mixed4=crypto_core_ed25519_add(pk,order4)
 assert not point(mixed) and not point(mixed4)
 assert not lib.hue_crypto_ed25519_verify(mixed,32,msg,len(msg),sig,64)
 assert not lib.hue_crypto_ed25519_verify(pk,32,msg,len(msg),crypto_core_ed25519_add(sig[:32],order2)+sig[32:],64)
 for bad in (ident,zero,order2,(2**255-19).to_bytes(32,'little'),(2**255-18).to_bytes(32,'little'),bytes([255])*32):
  assert not point(bad);assert not lib.hue_crypto_ed25519_verify(bad,32,msg,len(msg),ident+zero,64)
 out.raw=b'\xa5'*66
 assert not lib.hue_crypto_ed25519_sign(seed,31,msg,len(msg),dst,64) and out.raw==b'\xa5'*66
 assert not lib.hue_crypto_ed25519_sign(seed,32,msg,len(msg),dst,63) and out.raw==b'\xa5'*66
 assert not lib.hue_crypto_ed25519_public(seed,32,dst,31) and out.raw==b'\xa5'*66
# Compare strict point classification against an unrelated implementation on
# deterministic arbitrary compressed public inputs. libsodium's criterion may
# vary by version; report discrepancies instead of hiding them.
mismatches=[];valid=0
for i in range(1024):
 b=hashlib.sha256(i.to_bytes(4,'little')).digest();a=bool(point(b));s=bool(crypto_core_ed25519_is_valid_point(b));valid+=a
 if a!=s:mismatches.append((i,a,s))
print(f'{len(cases)} exact native libSodium signatures, {count} individual signature-byte tamper rejections; low/mixed order/invalid scalar/length refused. Random point oracle {valid}/1024 valid, {len(mismatches)} classification differences: {mismatches[:8]}')
assert not any(a and not s for _,a,s in mismatches),'unexpected permissive native point validation'
