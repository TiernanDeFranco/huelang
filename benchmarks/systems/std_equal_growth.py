"""Equal-count installed-std scaling control for the existing benchmark suite.
Only disposable copies are mutated; the compiler checkout and installed std
are never edited. Fresh process/empty Hue cache is not a cold OS file cache.
"""
import argparse, hashlib, json, os, shutil, statistics, subprocess, time
from pathlib import Path

SOURCE="use std::primitive::min_i32; fn main()->i32 { if min_i32(4,-2)!=-2 {return 1;} 0 }\n"
def command(cli,args,env,expect=True):
    start=time.perf_counter()
    proc=subprocess.run([str(cli),*map(str,args)],env=env,stdout=subprocess.PIPE,stderr=subprocess.PIPE)
    ms=(time.perf_counter()-start)*1000
    try:raw=json.loads(proc.stdout)
    except json.JSONDecodeError as exc:raise RuntimeError((proc.returncode,proc.stdout.decode(errors="replace"),proc.stderr.decode(errors="replace"))) from exc
    assert (proc.returncode==0)==expect,(proc.returncode,raw,proc.stderr.decode(errors="replace"))
    if expect: assert raw["ok"] and not raw["diagnostics"],raw
    return ms,raw

def fixture(base,mode,cli,std):
    root=base/mode;root.mkdir()
    shutil.copy2(cli,root/"hue.exe")
    (root/"hue-portable.json").write_text("{}",encoding="ascii")
    shutil.copytree(std,root/"std")
    target=(cli.parent/"libexec").resolve()
    command_ps="New-Item -ItemType Junction -Path '"+str(root/"libexec").replace("'","''")+"' -Target '"+str(target).replace("'","''")+"' | Out-Null"
    subprocess.run(["pwsh","-NoProfile","-Command",command_ps],check=True,capture_output=True)
    src=root/"std"/"src"
    functions=[f"pub fn growth_probe_{j}(x:u32)->u32 req:[x<1000]{{x+{j+1}}}" for j in range(4096)]
    if mode=="wide":
        for index in range(512):
            (src/f"growth_{index:04}.hue").write_text("\n".join(functions[index*8:(index+1)*8])+"\n",encoding="utf-8")
    elif mode=="dense":
        with (src/"primitive.hue").open("a",encoding="utf-8") as f:f.write("\n"+"\n".join(functions)+"\n")
    for p in (root/"original",root/"second"):
        p.mkdir();(p/"main.hue").write_text(SOURCE,encoding="utf-8")
    return root

def summarize(raw,wall,cache):
    timing=raw["timings"][0]; native=raw.get("native",{}); persistent=timing.get("persistent_cache") or {}
    return dict(wall_ms=wall,parse_hits=timing["parse_cache_hits"],parse_misses=timing["parse_cache_misses"],persistent_parse_hits=timing["persistent_parse_hits"],
        cache_bytes=sum(f.stat().st_size for f in cache.rglob("*") if f.is_file()) if cache.exists() else 0,
        timing=timing,native=native,proof_hits=persistent.get("hits"),proof_misses=persistent.get("misses"))

def run_build(root,backend,cache,proj,clean,env):
    app=proj/"app.exe";args=["build",proj,"--backend",backend,"--release","--jobs","8","--shared-cache",cache,"--out",app,"--json","--timings","--deny-trusted-c"]
    if clean:args.append("--clean")
    wall,raw=command(root/"hue.exe",args,env)
    subprocess.run([str(app)],capture_output=True,check=True)
    return summarize(raw,wall,cache)

def main():
    p=argparse.ArgumentParser();p.add_argument("--cli",type=Path,required=True);p.add_argument("--stdlib",type=Path,default=Path("std"));p.add_argument("--root",type=Path,default=Path("target/perf-probes/std-equal-growth"));p.add_argument("--pairs",type=int,default=3);p.add_argument("--backends",nargs="+",default=["cranelift","c"]);a=p.parse_args()
    cli=a.cli.resolve();base=a.root.resolve()/str(time.time_ns());base.mkdir(parents=True)
    env=dict(os.environ);env.pop("HUE_STD_PATH",None);env.pop("HUE_CACHE_DIR",None)
    roots={m:fixture(base,m,cli,a.stdlib.resolve()) for m in ("zero","wide","dense")}
    audits={}
    for m,root in roots.items():
        _,raw=command(root/"hue.exe",["verify",root/"original","--audit","--deny-trust","--deny-unchecked","--clean","--json"],env)
        assert raw["status"]=="VERIFIED"
        checks=raw["verification"]
        growth=sum("growth_probe_" in x["function"] for x in checks)
        assert growth==(4096 if m=="dense" else 0),(m,growth)
        audits[m]=dict(checked_functions=len(checks),growth_functions=growth,summary=raw["audit"]["summary"])
    rows=[]; sessions=[]
    for trial in range(a.pairs):
        for m in list(roots) if trial%2==0 else list(roots)[::-1]:
            root=roots[m]
            for backend in a.backends if trial%2==0 else a.backends[::-1]:
                cache=root/f"cache-{backend}-{trial}"
                row=dict(mode=m,backend=backend,trial=trial)
                for phase,project,clean in [("clean",root/"original",True),("empty_disk_cache",root/"original",False),("warm_same",root/"original",False),("warm_second",root/"second",False)]:
                    row[phase]=run_build(root,backend,cache,project,clean,env)
                if backend=="cranelift":
                    assert row["warm_same"]["native"]["cranelift_cache_hit"] and row["warm_second"]["native"]["cranelift_cache_hit"],row
                # An unchanged copy in a separate worktree must share verified proofs.
                assert row["warm_same"]["proof_misses"]==0 and row["warm_second"]["proof_misses"]==0,row
                edited=root/"second"/"main.hue"
                changed=SOURCE.replace("min_i32(4,-2)!=-2","min_i32(5,-3)!=-3")
                try:
                    edited.write_text(changed,encoding="utf-8")
                    row["edited_second"]=run_build(root,backend,cache,root/"second",False,env)
                    assert row["edited_second"]["proof_misses"]>0,row
                    row["edited_clean"]=run_build(root,backend,cache,root/"second",True,env)
                    assert row["edited_second"]["native"]["output_bytes"]==row["edited_clean"]["native"]["output_bytes"],row
                finally:edited.write_text(SOURCE,encoding="utf-8")
                rows.append(row)
                (base/"results.json").write_text(json.dumps(rows,indent=2),encoding="utf-8")
            for policy in ("memory_only","private_disk") if trial%2==0 else ("private_disk","memory_only"):
                session_env=dict(env)
                session_cache=root/f"session-cache-{trial}"
                if policy=="private_disk": assert not session_cache.exists()
                # An explicitly empty variable disables automatic installed cache
                # discovery without resetting the in-process Session. --clean
                # would instead create a fresh session for each repetition.
                session_env["HUE_CACHE_DIR"]="" if policy=="memory_only" else str(session_cache)
                wall,raw=command(root/"hue.exe",["check",root/"original","--timings","--json","--repeat","8"],session_env)
                ts=raw["timings"]; expected=4101 if m=="dense" else 5
                assert ts[0]["cache_hits"]==0 and ts[0]["cache_misses"]==expected
                assert all(t["cache_hits"]==expected and t["cache_misses"]==0 for t in ts[1:])
                assert all((t["persistent_cache"] is None)==(policy=="memory_only") for t in ts)
                sessions.append(dict(mode=m,policy=policy,trial=trial,whole_process_ms=wall,timings=ts))
                (base/"sessions-isolated.json").write_text(json.dumps(sessions,indent=2),encoding="utf-8")
    # Distinguish a genuinely loaded module from one merely installed.
    invalid="\npub fn growth_unprovable(x:u32)->u32 ens:[result==x] {0}\n"
    sentinels={}
    for m in ("wide","dense"):
        root=roots[m]; path=root/"std"/"src"/("growth_0000.hue" if m=="wide" else "primitive.hue");original=path.read_text(encoding="utf-8")
        try:
            path.write_text(original+invalid,encoding="utf-8")
            _,result=command(root/"hue.exe",["verify",root/"original","--audit","--deny-trust","--deny-unchecked","--clean","--json"],env,expect=m=="wide")
            sentinels[m]=dict(accepted=result["ok"],diagnostics=result["diagnostics"])
            if m=="wide":
                probe=root/"invalid_import";probe.mkdir();(probe/"main.hue").write_text("use std::growth_0000::growth_unprovable; fn main()->i32 { let x=growth_unprovable(1); if x!=1 {return 1;}0 }",encoding="utf-8")
                _,result=command(root/"hue.exe",["verify",probe,"--audit","--deny-trust","--deny-unchecked","--clean","--json"],env,expect=False)
                sentinels["wide_import"]=dict(accepted=result["ok"],diagnostics=result["diagnostics"])
        finally:path.write_text(original,encoding="utf-8")
    metadata=dict(sha256=hashlib.sha256(cli.read_bytes()).hexdigest(),audits=audits,sentinels=sentinels,pairs=a.pairs)
    (base/"run.json").write_text(json.dumps(metadata,indent=2),encoding="utf-8")
    for backend in a.backends:
        for m in roots:
            rs=[r for r in rows if r["backend"]==backend and r["mode"]==m]
            print(backend,m,audits[m]["checked_functions"], [(phase,round(statistics.median(r[phase]["wall_ms"] for r in rs),2),rs[0][phase]["parse_misses"],rs[0][phase]["native"]["functions"],rs[0][phase]["native"]["output_bytes"]) for phase in ("clean","empty_disk_cache","warm_same","warm_second")])
    print(base)
if __name__=="__main__":main()
