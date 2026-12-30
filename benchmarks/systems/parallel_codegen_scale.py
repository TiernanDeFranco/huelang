"""Matched serial/parallel Cranelift builds on scene_build_scale.py fixtures."""
import argparse
import json
import os
from pathlib import Path
import statistics
import subprocess
import time
from proof_publication import windows_peak


def measure(project, cli, jobs, label):
    exe = project / (f"{label}-compare.exe" if os.name == "nt" else f"{label}-compare")
    args = [str(cli), "build", str(project), "--backend", "cranelift",
            "--release", "--clean", "--jobs", str(jobs), "--out", str(exe),
            "--timings", "--json"]
    start = time.perf_counter()
    with subprocess.Popen(args, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as p:
        stdout, stderr = p.communicate()
        elapsed = (time.perf_counter()-start)*1000
        if p.returncode:
            raise subprocess.CalledProcessError(p.returncode, args, stdout, stderr)
        peak = windows_peak(p) if os.name == "nt" else None
    report = json.loads(stdout)
    native = report["native"]
    subprocess.run([str(exe)], check=True, capture_output=True)
    return dict(wall_ms=elapsed, peak_working_set_bytes=peak,
                **{k:native.get(k) for k in ("lower_ms", "machine_codegen_ms",
                    "object_ms", "link_ms", "output_bytes", "functions",
                    "cranelift_codegen_workers")},
                verify_ms=report["timings"][0]["verify_ms"])


def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("--root",required=True,type=Path,
                   help="Timestamped fixture root printed by scene_build_scale.py")
    p.add_argument("--baseline",required=True,type=Path)
    p.add_argument("--candidate",required=True,type=Path)
    p.add_argument("--sizes",nargs="+",type=int,default=[16,64,256])
    p.add_argument("--pairs",type=int,default=5)
    p.add_argument("--output",type=Path,default=Path("parallel-codegen-paired.json"))
    a=p.parse_args()
    if a.pairs<1:
        p.error("--pairs must be positive")
    modes=[("old8",a.baseline.resolve(),8),("new8",a.candidate.resolve(),8),
           ("new1",a.candidate.resolve(),1),("new4",a.candidate.resolve(),4),
           ("new16",a.candidate.resolve(),16)]
    rows=[]
    for n in a.sizes:
        project=a.root.resolve()/str(n)/"tree-a-0"
        for pair in range(a.pairs):
            current=[]
            for label,cli,jobs in (modes if pair%2==0 else modes[::-1]):
                result=measure(project,cli,jobs,label)
                assert result["functions"]==n*17+1,result
                row=dict(modules=n,trial=pair,label=label,**result)
                current.append(row)
                rows.append(row)
                print(json.dumps(row),flush=True)
                a.output.write_text(json.dumps(rows,indent=2),encoding="utf-8")
            assert len({r["output_bytes"] for r in current})==1,current
    for n in a.sizes:
        for label,_,_ in modes:
            series=[r for r in rows if r["modules"]==n and r["label"]==label]
            keys=("wall_ms","lower_ms","machine_codegen_ms","object_ms","link_ms","verify_ms")
            medians={k:round(statistics.median(r[k] for r in series),3) for k in keys}
            if series[0]["peak_working_set_bytes"] is not None:
                medians["peak_working_set_mib"]=round(statistics.median(r["peak_working_set_bytes"] for r in series)/1048576,2)
            print(n,label,medians)


if __name__=="__main__":
    main()
