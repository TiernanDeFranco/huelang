"""Matched per-function Cranelift reuse on distinct and repeated scene kernels."""
import argparse
import json
import os
from pathlib import Path
import statistics
import subprocess
import time
from proof_publication import windows_peak


def create(root, modules, unique):
    root.mkdir(parents=True)
    entry=[]
    for m in range(modules):
        name=f"scene_{m}"
        code=["pub struct Point { x:f32, y:f32, z:f32 }"]
        constants=[m*16+i+1 if unique else (m*16+i)%64+1 for i in range(16)]
        for i,c in enumerate(constants):
            code.append(f"""fn measure_{i}(points:&[Point], n:usize)->f32 req:[n<points.len()] {{
    let v=points[n];
    (v.x + v.y) + v.z + {c}.0
}}""")
        code.append("pub fn check()->bool {\n let points=[Point{x:1.0,y:2.0,z:3.0}];")
        for i,c in enumerate(constants):
            code.append(f" if measure_{i}(&points,0)!={c+6}.0 {{return false;}}")
        code.append(" true\n}")
        (root/f"{name}.hue").write_text("\n".join(code)+"\n",encoding="utf-8")
        entry.append(f"use {name};")
    entry.append("fn main()->i32 {")
    entry.extend(f" if !scene_{m}::check(){{return 1;}}" for m in range(modules))
    entry.append(" 0\n}")
    (root/"main.hue").write_text("\n".join(entry)+"\n",encoding="utf-8")


def measure(cli, project, cache, jobs, clean=False):
    exe=project/("app.exe" if os.name=="nt" else "app")
    args=[str(cli),"build",str(project),"--backend","cranelift","--release","--jobs",str(jobs),
          "--shared-cache",str(cache),"--out",str(exe),"--json","--timings"]
    if clean:
        args.append("--clean")
    start=time.perf_counter()
    with subprocess.Popen(args,stdout=subprocess.PIPE,stderr=subprocess.PIPE) as p:
        out,err=p.communicate()
        elapsed=(time.perf_counter()-start)*1000
        if p.returncode:
            raise subprocess.CalledProcessError(p.returncode,args,out,err)
        peak=windows_peak(p) if os.name=="nt" else None
    report=json.loads(out)
    subprocess.run([str(exe)],check=True,capture_output=True)
    timing=report["timings"][0]; native=report["native"]; proof=timing["persistent_cache"] or {}
    return dict(wall_ms=elapsed,peak_working_set_bytes=peak,
                proof_hits=proof.get("hits",0),proof_misses=proof.get("misses",0),
                fingerprint_workers=proof.get("fingerprint_workers"),
                **{k:proof.get(k) for k in ("snapshot_read_ms","snapshot_envelope_ms","snapshot_checksum_ms","snapshot_entries_ms","snapshot_merge_read_ms","snapshot_merge_reused")},
                reused_without_reencode=proof.get("reused_without_reencode",0),
                **{k:timing.get(k) for k in ("verify_ms","cache_ms","type_ms","parse_ms","load_ms","resolve_ms","body_lowering_workers")},
                **{k:native.get(k) for k in ("object_cache_key_ms","object_cache_lookup_ms","object_cache_publish_ms","emit_ms","optimize_ms","native_body_copy_workers","lower_ms","machine_codegen_ms","link_ms","output_bytes",
                    "functions","cranelift_cache_hit","cranelift_function_cache_hits",
                    "cranelift_function_cache_misses","cranelift_function_cache_read_ms",
                    "cranelift_function_cache_publish_ms")},
                cache_bytes=sum(f.stat().st_size for f in cache.rglob("*") if f.is_file()) if cache.exists() else 0)


def trial(cli, root, n, unique, jobs):
    a=root/"tree-a";b=root/"tree-b";cache=root/"cache"
    create(a,n,unique);create(b,n,unique)
    audit=json.loads(subprocess.check_output([str(cli),"verify",str(a),"--audit","--deny-trust","--deny-unchecked","--clean","--json"]))
    assert audit["status"]=="VERIFIED" and not audit["diagnostics"]
    rows={}
    rows["clean"]=measure(cli,a,cache,jobs,True)
    rows["cold"]=measure(cli,a,cache,jobs)
    rows["warm"]=measure(cli,a,cache,jobs)
    rows["relocated"]=measure(cli,b,cache,jobs)
    path=a/"scene_0.hue";old=path.read_text(encoding="utf-8")
    edited=old.replace("(v.x + v.y) + v.z + 1.0","(v.x + v.y) + (v.z + 1.0)",1)
    assert edited!=old
    path.write_text(edited,encoding="utf-8")
    try:
        rows["edited"]=measure(cli,a,cache,jobs)
    finally:
        path.write_text(old,encoding="utf-8")
    rows["undo"]=measure(cli,a,cache,jobs)
    assert all(rows[k]["functions"]==n*17+1 for k in rows)
    for k in ("warm","relocated","undo"):
        assert rows[k]["proof_misses"]==0 and rows[k]["cranelift_cache_hit"],rows[k]
    return rows,audit["audit"]["summary"]["proven_obligations"]


def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("--baseline",required=True,type=Path)
    p.add_argument("--candidate",required=True,type=Path)
    p.add_argument("--sizes",nargs="+",type=int,default=[64,256])
    p.add_argument("--variants",nargs="+",choices=["unique","repeated"],default=["unique","repeated"])
    p.add_argument("--jobs",type=int,default=16)
    p.add_argument("--pairs",type=int,default=3)
    p.add_argument("--root",type=Path,default=Path("target/perf-probes/incremental-stencil-scale"))
    a=p.parse_args()
    base=a.root.resolve()/str(time.time_ns());base.mkdir(parents=True)
    modes=[("baseline",a.baseline.resolve()),("stencils",a.candidate.resolve())]
    rows=[]
    for variant in a.variants:
        for n in a.sizes:
            for pair in range(a.pairs):
                for label,cli in (modes if pair%2==0 else modes[::-1]):
                    root=base/variant/str(n)/str(pair)/label
                    values,obligations=trial(cli,root,n,variant=="unique",a.jobs)
                    item=dict(variant=variant,modules=n,trial=pair,label=label,obligations=obligations,**values)
                    rows.append(item);print(json.dumps(item),flush=True)
                    (base/"results.json").write_text(json.dumps(rows,indent=2),encoding="utf-8")
    print("Results:",base/"results.json")


if __name__=="__main__":
    main()
