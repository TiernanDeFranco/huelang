from pathlib import Path
import json
from nacl.signing import SigningKey
from nacl.bindings import crypto_core_ed25519_add

def arr(b):return '['+','.join(map(str,b))+']'
seeds=[bytes.fromhex('9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60'),bytes.fromhex('4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb')]
msgs=[b'',b'\x72']
for i,n in enumerate([0,15,16,63,64,65,128,1024]):
 seeds.append(bytes((j*43+i*7+19)%256 for j in range(32)));msgs.append(bytes((j*37+i*5+3)%256 for j in range(n)))
cases=[];lines=['use std::crypto::{ed25519_public,ed25519_sign,ed25519_verify};']
for i,(seed,msg) in enumerate(zip(seeds,msgs)):
 key=SigningKey(seed);pk=bytes(key.verify_key);sig=key.sign(msg).signature
 cases.append(dict(seed=seed.hex(),message=msg.hex(),public=pk.hex(),signature=sig.hex()))
 n=len(msg)
 lines.append(f'''fn case_{i}()->bool{{
 let seed:[u8;32]={arr(seed)};let msg:[u8;{max(n,1)}]={arr(msg or bytes(1))};
 let expected_public:[u8;32]={arr(pk)};let expected_sig:[u8;64]={arr(sig)};
 let got_key=ed25519_public(&seed);if got_key==None{{return false;}}let public=got_key.inner();
 let got_sig=ed25519_sign(&seed,msg[0..{n}]);if got_sig==None{{return false;}}let signed=got_sig.inner();
 for j in 0..32{{if public[j]!=expected_public[j]{{return false;}}}}
 for j in 0..64{{if signed[j]!=expected_sig[j]{{return false;}}}}
 if !ed25519_verify(&public,msg[0..{n}],&signed){{return false;}}
 let mut changed=signed;changed[{i%64}]=changed[{i%64}].bit_xor(1);
 if ed25519_verify(&public,msg[0..{n}],&changed){{return false;}}
 true
}}''')
assert cases[0]['public']=='d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a'
assert cases[0]['signature']=='e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b'
assert cases[1]['public']=='3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c'
identity=bytes([1])+bytes(31); torsion=(2**255-20).to_bytes(32,'little'); mixed=crypto_core_ed25519_add(bytes.fromhex(cases[0]['public']),torsion)
forged=identity+bytes(32)
lines.append(f'''fn refusal()->bool{{
 let identity:[u8;32]={arr(identity)};let msg:[u8;1]=[9];let forged:[u8;64]={arr(forged)};
 let mixed:[u8;32]={arr(mixed)};let pk:[u8;32]={arr(bytes.fromhex(cases[0]['public']))};
 let valid:[u8;64]={arr(bytes.fromhex(cases[0]['signature']))};
 if ed25519_verify(&identity,&msg,&forged)||ed25519_verify(&mixed,msg[0..0],&valid)||ed25519_verify(&pk,msg[0..0],&forged){{return false;}}true
}}''')
lines.append('fn main()->i32{')
for i in range(len(cases)):lines.append(f' if !case_{i}(){{return {i+1};}}')
lines.append(' if !refusal(){return 20;}0\n}')
Path(__file__).with_name('main.hue').write_text('\n'.join(lines)+'\n');Path(__file__).with_name('vectors.json').write_text(json.dumps(cases,indent=2)+'\n')
