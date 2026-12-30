"""Independent binary cursor oracle using Python integer byte conversion."""
from pathlib import Path
import random,subprocess,sys

def generate():
    rng=random.Random(0xB17C)
    rows=["use std::io::cursor::start;"]
    for case in range(32):
        cap=[1,2,3,5,9,13,16,24][case%8]
        data=bytearray(rng.randrange(256) for _ in range(cap))
        pos=0
        rows += [f"fn case_{case}()->i32 {{",f"let mut bytes:[u8;{cap}]=[{','.join(map(str,data))}];let mut cursor=start();"]
        for step in range(16):
            fail=case*100+step+1
            width=rng.choice([1,2,4,8]); endian=rng.choice(["little","big"])
            name=f"u{width*8}"+('' if width==1 else ('_le' if endian=='little' else '_be'))
            op=rng.randrange(4)
            if op==0:
                value=rng.randrange(1,1<<(width*8))
                ok=pos+width<=cap
                rows += [f"let result=cursor.write_{name}(&mut bytes,{value});if (result!=None)!={'true' if ok else 'false'}{{return {fail};}}cursor=result??cursor;"]
                if ok:
                    data[pos:pos+width]=value.to_bytes(width,endian);pos+=width
            elif op==1:
                ok=pos+width<=cap
                expected=int.from_bytes(data[pos:pos+width],endian) if ok else 0
                rows += [f"let result=cursor.read_{name}(&bytes);if (result.value!=None)!={'true' if ok else 'false'} || (result.value??0)!={expected}{{return {fail};}}cursor=result.cursor;"]
                if ok: pos+=width
            elif op==2:
                new=rng.randrange(cap+3);ok=new<=cap
                rows += [f"let ok=cursor.seek({new},{cap});if ok!={'true' if ok else 'false'}{{return {fail};}}"]
                if ok: pos=new
            else:
                count=rng.randrange(cap+3);ok=pos+count<=cap
                rows += [f"let ok=cursor.skip({count},{cap});if ok!={'true' if ok else 'false'}{{return {fail};}}"]
                if ok: pos+=count
            rows += [f"if cursor.position()!={pos}{{return {fail};}}"]
        for i,b in enumerate(data): rows += [f"if bytes[{i}]!={b}{{return {case*100+90};}}"]
        rows += ["0}"]
    rows += ["fn main()->i32 {"]
    for case in range(32): rows += [f"let r=case_{case}();if r!=0{{return r;}}"]
    return "\n".join(rows+["0}",""])

if __name__=="__main__":
    hue=Path(sys.argv[1]).resolve(); output=Path(sys.argv[2]).resolve()
    output.mkdir(parents=True,exist_ok=True)
    src=output/"oracle.hue";src.write_text(generate(),encoding="utf-8")
    subprocess.run([str(hue),"verify",str(src),"--deny-trust","--deny-unchecked"],check=True,stdout=subprocess.DEVNULL)
    for be in ("c","cranelift"):
        for release in (False,True):
            exe=output/f"{be}-{'release' if release else 'dev'}.exe"
            cmd=[str(hue),"build",str(src),"--backend",be,"--out",str(exe),"--deny-trusted-c"]
            if release: cmd.append("--release")
            subprocess.run(cmd,check=True,stdout=subprocess.DEVNULL)
            subprocess.run([str(exe)],check=True)
            print(f"PASS {be} release={release}: 512 operations",flush=True)
