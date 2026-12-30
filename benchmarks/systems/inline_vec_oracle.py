"""Deterministic native initialized-prefix inline-vector oracle; CLI and HUE_STD_PATH required."""
import random
from pathlib import Path
import subprocess
import sys


def generate():
    rng=random.Random(0x1A11CE)
    lines=["use std::collections::inline_vec::InlineVec;"]
    cases=32
    for case in range(cases):
        cap=[1,2,3,4,5,8,16,32][case%8]
        kind="i32" if case<16 else "u16"
        model=[]
        lines += [f"fn case_{case}()->i32 {{",f"let mut a:InlineVec<{kind};{cap}>;a.len=0;"]
        for step in range(16):
            op=rng.randrange(8)
            index=rng.randrange(len(model)+2)
            value=rng.randrange(1,1000)
            fail=case*100+step+1
            if op<2:
                ok=len(model)<cap
                if ok: model.append(value)
                lines += [f"let got=a.try_push({value});if got!={'true' if ok else 'false'}{{return {fail};}}"]
            elif op==2:
                expected=model.pop() if model else 0
                lines += [f"let got=a.pop();if (got??0)!={expected}{{return {fail};}}"]
            elif op==3:
                expected=model[index] if index<len(model) else 0
                if index<len(model): model[index]=value
                lines += [f"let got=a.replace({index},{value});if (got??0)!={expected}{{return {fail};}}"]
            elif op==4:
                expected=model[index] if index<len(model) else 0
                if index<len(model):
                    model[index]=model[-1]
                    model.pop()
                lines += [f"let got=a.swap_remove({index});if (got??0)!={expected}{{return {fail};}}"]
            elif op==5:
                ok=index<=len(model)
                if ok: del model[index:]
                lines += [f"let got=a.truncate({index});if got!={'true' if ok else 'false'}{{return {fail};}}"]
            elif op==6:
                model.clear()
                lines += ["a.clear();"]
            else:
                expected=model[index] if index<len(model) else 0
                lines += [f"if (a.get({index})??0)!={expected}{{return {fail};}}"]
            lines += [f"if a.len()!={len(model)}{{return {fail};}}"]
            for i,v in enumerate(model):
                lines += [f"if (a.get({i})??0)!={v}{{return {fail};}}"]
            lines += [f"if a.get({len(model)})!=None{{return {fail};}}"]
        lines += ["0}"]
    lines += ["fn main()->i32 {"]
    for case in range(cases): lines += [f"let r=case_{case}();if r!=0{{return r;}}"]
    return "\n".join(lines+["0}",""])


if __name__=="__main__":
    hue=Path(sys.argv[1]).resolve()
    output=Path(sys.argv[2]).resolve()
    output.mkdir(parents=True,exist_ok=True)
    source=output/"oracle.hue"
    source.write_text(generate(),encoding="utf-8")
    subprocess.run([str(hue),"verify",str(source),"--deny-trust","--deny-unchecked"],check=True,stdout=subprocess.DEVNULL)
    for backend in ("c","cranelift"):
        for release in (False,True):
            exe=output/f"{backend}-{'release' if release else 'dev'}.exe"
            command=[str(hue),"build",str(source),"--backend",backend,"--out",str(exe),"--deny-trusted-c"]
            if release: command.append("--release")
            subprocess.run(command,check=True,stdout=subprocess.DEVNULL)
            subprocess.run([str(exe)],check=True)
            print(f"PASS {backend} release={release}: 512 operations",flush=True)
