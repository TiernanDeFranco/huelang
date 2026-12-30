"""Matched large standard library Session relocation benchmark.

Build the same std_session_probe example against old/new commits, preserving
both executable files. This runner creates a disposable installed std copy
and alternates two application roots whose function/file identifiers differ.
No persistent proof cache is used by the API-level Session harness.
"""
import argparse
import csv
import io
import json
import os
from pathlib import Path
import shutil
import statistics as stats
import subprocess
import time
from proof_publication import windows_peak

def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("--baseline",type=Path,required=True)
    p.add_argument("--candidate",type=Path,required=True)
    p.add_argument("--stdlib",type=Path,default=Path("std"))
    p.add_argument("--root",type=Path,default=Path("target/perf-probes/std-session-relocation"))
    p.add_argument("--pairs",type=int,default=5)
    a=p.parse_args()
    base=a.root.resolve()/str(time.time_ns());base.mkdir(parents=True)
    shutil.copytree(a.stdlib.resolve(),base/"std")
    (base/"hue-portable.json").write_text("{}",encoding="ascii")
    with (base/"std/src/primitive.hue").open("a",encoding="utf-8") as f:
        f.write("\n"+"\n".join(f"pub fn growth_probe_{j}(x:u32)->u32 req:[x<1000]{{x+{j+1}}}" for j in range(4096))+"\n")
    root=base/"projects";(root/"a").mkdir(parents=True);(root/"b").mkdir()
    (root/"a/main.hue").write_text("use std::primitive::min_i32; fn main()->i32 { if min_i32(4,-2)!=-2 {return 1;} 0 }\n",encoding="utf-8")
    (root/"b/main.hue").write_text("use std::primitive::min_i32; use helper::n; fn extra()->i32 { n() } fn main()->i32 { if min_i32(extra(),-2)!=-2 {return 1;} 0 }\n",encoding="utf-8")
    (root/"b/helper.hue").write_text("pub fn n()->i32 {4}\n",encoding="utf-8")
    exes={}
    for mode,source in [("baseline",a.baseline),("candidate",a.candidate)]:
        exes[mode]=base/(mode+(".exe" if os.name=="nt" else ""))
        shutil.copy2(source.resolve(),exes[mode])
    env=dict(os.environ);env.pop("HUE_STD_PATH",None);env["HUE_CACHE_DIR"]=""
    rows=[];peaks=[]
    for pair in range(a.pairs):
        for mode in ("baseline","candidate") if pair%2==0 else ("candidate","baseline"):
            with subprocess.Popen([str(exes[mode]),str(root)],env=env,stdout=subprocess.PIPE,stderr=subprocess.PIPE) as proc:
                out,err=proc.communicate()
                if proc.returncode:raise subprocess.CalledProcessError(proc.returncode,proc.args,out,err)
                peak=windows_peak(proc) if os.name=="nt" else None
            data=list(csv.DictReader(io.StringIO(out.decode())))
            assert len(data)==18 and all(int(r["portable_hits"])==4100 for r in data)
            rows.extend(dict(pair=pair,mode=mode,**r) for r in data)
            peaks.append(dict(pair=pair,mode=mode,peak_working_set_bytes=peak))
            (base/"paired.json").write_text(json.dumps(dict(rows=rows,peaks=peaks),indent=2),encoding="utf-8")
    for mode in ("baseline","candidate"):
        for variant in ("0","1"):
            r=[row for row in rows if row["mode"]==mode and row["variant"]==variant]
            print(mode,variant,{k:round(stats.median(float(row[k]) for row in r),3) for k in ("wall_ms","cache_ms","verify_ms","type_ms","resolve_ms")})
        if os.name=="nt":
            print(mode,"peak MB",stats.median(p["peak_working_set_bytes"] for p in peaks if p["mode"]==mode)/1e6)
    print(base/"paired.json")
if __name__=="__main__":main()
