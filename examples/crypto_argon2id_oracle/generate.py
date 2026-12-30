"""Generate independent Argon2 v1.3 vectors via argon2-cffi/libargon2."""
from argon2.low_level import hash_secret_raw, Type
from pathlib import Path
import json

def arr(b): return '['+','.join(map(str,b))+']'
lines=['use std::crypto::{Argon2idParams,argon2id_default_params,argon2id};']
cases=[]
for i,(pn,sn,m,t,p,n) in enumerate([(0,16,8,1,1,16),(1,16,32,2,1,32),(8,16,129,3,2,32),(17,32,37,1,3,64),(64,16,256,2,4,32),(256,16,1024,3,8,48),(9,16,65536,3,4,32),(5,16,32,1,4,16),(31,17,257,1,2,17)]):
    password=bytes((j*29+i*13+7)%256 for j in range(pn));salt=bytes((j*71+i*9+3)%256 for j in range(sn))
    expected=hash_secret_raw(password,salt,t,m,p,n,Type.ID,version=19)
    cases.append(dict(password=password.hex(),salt=salt.hex(),memory_kib=m,passes=t,lanes=p,result=expected.hex()))
    param='argon2id_default_params()' if i==6 else f'Argon2idParams{{memory_kib:{m},passes:{t},lanes:{p}}}'
    lines.append(f'''@fn case_{i}()->bool{{
    let password:[u8;{max(1,pn)}]={arr(password or bytes(1))};let salt:[u8;{sn}]={arr(salt)};
    let expected:[u8;{n}]={arr(expected)};let z:u8=165;let mut out:[u8;{n+2}]=[z;{n+2}];
    if !argon2id@(password[0..{pn}],&salt,{param},out[1..{n+1}]){{return false;}}
    if out[0]!=165||out[{n+1}]!=165{{return false;}}
    for j in 0..{n}{{if out[j+1]!=expected[j]{{return false;}}}}
    true
}}''')
lines.append('''@fn refusal()->bool{
    let p:[u8;1]=[1];let z:u8=165;let salt:[u8;16]=[z;16];let mut out:[u8;65]=[z;65];
    let good=Argon2idParams{memory_kib:32,passes:1,lanes:1};
    if argon2id@(&p,salt[0..15],good,out[0..32]) || argon2id@(&p,&salt,good,out[0..15]) || argon2id@(&p,&salt,good,&mut out){return false;}
    if argon2id@(&p,&salt,Argon2idParams{memory_kib:7,passes:1,lanes:1},out[0..32]) ||
       argon2id@(&p,&salt,Argon2idParams{memory_kib:31,passes:1,lanes:4},out[0..32]) ||
       argon2id@(&p,&salt,Argon2idParams{memory_kib:262145,passes:1,lanes:1},out[0..32]) ||
       argon2id@(&p,&salt,Argon2idParams{memory_kib:32,passes:0,lanes:1},out[0..32]) ||
       argon2id@(&p,&salt,Argon2idParams{memory_kib:32,passes:17,lanes:1},out[0..32]) ||
       argon2id@(&p,&salt,Argon2idParams{memory_kib:32,passes:1,lanes:0},out[0..32]) ||
       argon2id@(&p,&salt,Argon2idParams{memory_kib:32,passes:1,lanes:17},out[0..32]){return false;}
    for i in 0..65{if out[i]!=165{return false;}}true
}''')
lines.append('@fn main()->i32{')
for i in range(len(cases)):lines.append(f'    if !case_{i}@(){{return {i+1};}}')
lines.append('    if !refusal@(){return 20;} 0\n}')
Path(__file__).with_name('main.hue').write_text('\n'.join(lines)+'\n')
Path(__file__).with_name('vectors.json').write_text(json.dumps(cases,indent=2)+'\n')
