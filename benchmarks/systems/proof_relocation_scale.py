"""Measure one length-changing edit in a module with many independent leaves."""
import argparse
import json
from pathlib import Path
import subprocess
import time
from incremental_stencil_scale import measure

def trial(cli, root, count, jobs):
    project=root/"tree"
    project.mkdir(parents=True)
    src=project/"scene.hue"
    funcs=["pub struct Point { x:f32, y:f32, z:f32 }"]
    for i in range(count):
        funcs.append(f"fn measure_{i}(points:&[Point], n:usize)->f32 req:[n<points.len()] {{ let v=points[n]; (v.x + v.y) + v.z + {i+1}.0 }}")
    for j in range(0,count,128):
        funcs.append(f"fn check_{j}()->bool {{ let points=[Point{{x:1.0,y:2.0,z:3.0}}];")
        funcs.extend(f" if measure_{i}(&points,0)!={i+7}.0 {{return false;}}" for i in range(j,min(j+128,count)))
        funcs.append(" true\n}")
    funcs.append("pub fn check()->bool {")
    funcs.extend(f" if !check_{j}(){{return false;}}" for j in range(0,count,128))
    funcs.append(" true\n}")
    original="\n".join(funcs)+"\n"
    src.write_text(original,encoding="utf-8")
    (project/"main.hue").write_text("use scene;\nfn main()->i32 { if !scene::check(){return 1;} 0 }\n",encoding="utf-8")
    audit=json.loads(subprocess.check_output([str(cli),"verify",str(project),"--audit","--deny-trust","--deny-unchecked","--clean","--json"]))
    assert audit["status"]=="VERIFIED" and not audit["diagnostics"]
    cache=root/"cache"
    rows={k:measure(cli,project,cache,jobs,clean=(k=="clean")) for k in ("clean","cold","warm")}
    edited=original.replace("(v.x + v.y) + v.z + 1.0","(v.x + v.y) + (v.z + 1.0)",1)
    assert edited!=original
    src.write_text(edited,encoding="utf-8")
    try:
        rows["edited"]=measure(cli,project,cache,jobs)
    finally:
        src.write_text(original,encoding="utf-8")
    rows["undo"]=measure(cli,project,cache,jobs)
    assert all(v["functions"]==count+(count+127)//128+2 for v in rows.values())
    assert rows["warm"]["proof_misses"]==0 and rows["warm"]["cranelift_cache_hit"]
    return rows

def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("--baseline",type=Path,required=True)
    p.add_argument("--candidate",type=Path)
    p.add_argument("--sizes",nargs="+",type=int,default=[1024,4096])
    p.add_argument("--pairs",type=int,default=3)
    p.add_argument("--jobs",type=int,default=16)
    p.add_argument("--root",type=Path,default=Path("target/perf-probes/proof-relocation-scale"))
    a=p.parse_args()
    base=a.root.resolve()/str(time.time_ns());base.mkdir(parents=True)
    modes=[("baseline",a.baseline.resolve())]
    if a.candidate: modes.append(("candidate",a.candidate.resolve()))
    results=[]
    for n in a.sizes:
        for i in range(a.pairs):
            for name,cli in modes if i%2==0 else modes[::-1]:
                row=dict(functions=n,trial=i,label=name,**trial(cli,base/str(n)/str(i)/name,n,a.jobs))
                results.append(row);print(json.dumps(row),flush=True)
                (base/"results.json").write_text(json.dumps(results,indent=2),encoding="utf-8")
    print("Results:",base/"results.json")
if __name__=="__main__": main()
