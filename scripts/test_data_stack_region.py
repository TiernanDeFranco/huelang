"""Build the compiler-private virtual-stack region on an installed native C compiler.

Run: python scripts/test_data_stack_region.py --cc PATH_TO_CLANG
The fixed test also compiles the provider with no hosted OS dependencies.
"""
import argparse
import json
import os
import platform
from pathlib import Path
import shutil
import struct
import subprocess

ROOT=Path(__file__).resolve().parents[1]
def run(args):
    subprocess.run([str(x) for x in args],cwd=ROOT,check=True)
def undefined_coff(path):
    b=path.read_bytes()
    _,_,_,off,n,_,_=struct.unpack_from("<HHIIIHH",b)
    strings=off+18*n
    refs=[]
    i=0
    while i<n:
        entry=b[off+18*i:off+18*(i+1)]
        if entry[:4]==b"\0"*4:
            start=strings+struct.unpack_from("<I",entry,4)[0]
            name=b[start:b.index(0,start)].decode()
        else:
            name=entry[:8].split(b"\0")[0].decode()
        _,section,_,storage,aux=struct.unpack_from("<IhHBB",entry,8)
        if section==0 and storage==2:refs.append(name)
        i+=1+aux
    return refs

def main():
    p=argparse.ArgumentParser()
    p.add_argument("--cc",default=os.environ.get("HUE_CC") or shutil.which("clang") or shutil.which("cc"))
    p.add_argument("--hue",help="Also audit ordinary compiled Hue in supported native backends and both profiles")
    p.add_argument("--output",default=str(ROOT/"target/perf-probes/virtual-data-stack"))
    args=p.parse_args()
    if not args.cc:p.error("a native C compiler is required")
    out=Path(args.output).resolve()
    out.mkdir(parents=True,exist_ok=True)
    native=ROOT/"crates/huec/src/native"
    source=native/"data_stack_region.c"
    driver=ROOT/"tests/fixtures/data_stack_region/driver.c"
    receipt={}
    for opt in [0,2]:
        common=[args.cc,"-std=c11","-DHUE_DATA_STACK_TESTING","-Wall","-Wextra","-Werror",f"-O{opt}",f"-I{native}"]
        for mode in ["host","freestanding"]:
            define=[] if mode=="host" else ["-ffreestanding","-DHUE_DATA_STACK_FREESTANDING"]
            obj=out/f"{mode}-O{opt}.o"
            executable=out/f"{mode}-O{opt}.exe"
            run(common+define+["-c",source,"-o",obj])
            run(common+([] if mode=="host" else ["-DHUE_DATA_STACK_FREESTANDING"])+[obj,driver,"-o",executable])
            run([executable])
            entry={"passed":True}
            if os.name=="nt":
                refs=undefined_coff(obj)
                entry["undefined_symbols"]=refs
                assert not any(name.removeprefix("__imp_") in ("malloc","calloc","realloc","free") for name in refs)
                if mode=="freestanding":
                    assert not refs,refs
            elif platform.system()=="Darwin":
                listing=subprocess.check_output(["/usr/bin/nm","-u",str(obj)],text=True)
                refs=[line.split()[-1] for line in listing.splitlines() if line.strip()]
                entry["undefined_symbols"]=refs
                assert not any(name.lstrip("_") in ("malloc","calloc","realloc","free") for name in refs)
                if mode=="freestanding":
                    assert not refs,refs
            receipt[f"{mode}-O{opt}"]=entry
    if args.hue:
        env=os.environ.copy()
        env["HUE_STD_PATH"]=str(ROOT/"std/src")
        env["HUE_CC"]=args.cc
        env["PATH"]=str(Path(args.cc).parent)+os.pathsep+env.get("PATH","")
        source=ROOT/"examples/virtual_data_stack/main.hue"
        backends=("c",) if platform.system()=="Darwin" and platform.machine()=="arm64" else ("c","cranelift")
        for backend in backends:
            for release in (False,True):
                key=f"hue-{backend}-{'release' if release else 'dev'}"
                executable=out/f"{key}.exe"
                command=[args.hue,"build",str(source),"--backend",backend,"--deny-trusted-c",
                         "--out",str(executable),"--jobs","1"]
                if release:command.append("--release")
                subprocess.run(command,cwd=ROOT,env=env,check=True)
                subprocess.run([str(executable)],cwd=ROOT,check=True)
                receipt[key]={"passed":True,"binary_bytes":executable.stat().st_size}
    (out/"receipt.json").write_text(json.dumps(receipt,indent=2)+"\n")
    print(json.dumps(receipt,indent=2))
if __name__=="__main__":main()
