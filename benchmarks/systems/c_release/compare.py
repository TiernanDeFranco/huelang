"""Reproduce same-process C/Hue kernel comparisons on Windows.
Supply independently built old/new Hue CLIs with matching std sources.
No benchmark code is in the measured Rust compiler process.
"""
import argparse, csv, io, json, os, pathlib, random, shutil, statistics, subprocess, time
HERE = pathlib.Path(__file__).resolve().parent
def run(argv, cwd):
    start=time.perf_counter()
    p=subprocess.run(list(map(str,argv)),cwd=cwd,capture_output=True,text=True,encoding="utf-8")
    if p.returncode:
        raise RuntimeError(f"{argv}: {p.returncode}\n{p.stdout}\n{p.stderr}")
    return p.stdout,(time.perf_counter()-start)*1000
def main():
    ap=argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--baseline",type=pathlib.Path,required=True)
    ap.add_argument("--candidate",type=pathlib.Path,required=True)
    ap.add_argument("--baseline-backend",choices=("c","cranelift"),default="c")
    ap.add_argument("--candidate-backend",choices=("c","cranelift"),default="c")
    ap.add_argument("--out",type=pathlib.Path,required=True)
    ap.add_argument("--runs",type=int,default=3)
    ap.add_argument("--build-runs",type=int,default=3)
    ap.add_argument("--cases",nargs="+",default=["kernels","particle"],choices=["kernels","particle","calls","particle_auto","arg_forward","projected","fused","straight","float_maps"])
    args=ap.parse_args()
    args.out=args.out.resolve()
    args.out.mkdir(parents=True,exist_ok=True)
    data={}
    plan=[]
    for label,exe,backend in (("old",args.baseline.resolve(),args.baseline_backend),("new",args.candidate.resolve(),args.candidate_backend)):
        for case in args.cases:
            work=args.out/f"{label}-{case}"
            work.mkdir(exist_ok=True)
            for suffix in ("hue","c"):
                shutil.copyfile(HERE/f"{case}.{suffix}",work/f"{case}.{suffix}")
            audit,_=run([exe,"verify",f"{case}.hue","--audit","--json","--clean"],work)
            (work/"audit.json").write_text(audit)
            a=json.loads(audit)["audit"]["summary"]
            assert not a["unchecked_sites"] and not a["terminating_checks"] and not a["unverified_obligations"],a
            output=work/"bench.exe"
            receipt,ms=run([exe,"build",f"{case}.hue","--backend",backend,"--release","--clean","--out",output,"--timings","--json"],work)
            (work/"build.json").write_text(receipt)
            data[label+"-"+case]={"audit":a,"build_wall_ms":ms,"build_samples_ms":[ms],"build_codegen_ms":[json.loads(receipt)["native"]["codegen_ms"]],"binary_bytes":output.stat().st_size,"rows":[]}
            plan.append((label,case,work,output,exe,backend))
    rng=random.Random(20261227)
    for r in range(1,args.build_runs):
        rng.shuffle(plan)
        for label,case,work,output,exe,backend in plan:
            receipt,ms=run([exe,"build",f"{case}.hue","--backend",backend,"--release","--clean","--out",output,"--timings","--json"],work)
            (work/f"build{r}.json").write_text(receipt)
            data[label+"-"+case]["build_samples_ms"].append(ms)
            data[label+"-"+case]["build_codegen_ms"].append(json.loads(receipt)["native"]["codegen_ms"])
    for r in range(args.runs):
        rng.shuffle(plan)
        for label,case,work,output,exe,backend in plan:
            result,_=run([output],work)
            (work/f"run{r}.csv").write_text(result)
            data[label+"-"+case]["rows"].extend(list(csv.DictReader(io.StringIO(result))))
    for key,result in data.items():
        rows=result["rows"]
        groups=sorted(set(r.get("case","particles") for r in rows))
        result["medians_ns"]={}
        for group in groups:
            sub=[r for r in rows if r.get("case","particles")==group]
            result["medians_ns"][group]={k:statistics.median(float(r[k]) for r in sub) for k in sub[0] if k.endswith("_ns")}
        print(key,result["medians_ns"],"bytes",result["binary_bytes"],"clean build ms",round(statistics.median(result["build_samples_ms"]),2),"codegen ms",round(statistics.median(result["build_codegen_ms"]),2))
    (args.out/"summary.json").write_text(json.dumps(data,indent=2))
if __name__=="__main__":
    main()
