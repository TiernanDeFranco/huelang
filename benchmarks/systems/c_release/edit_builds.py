"""Compare edit-to-executable latency on a small verified multi-file example.
Requires an installed Hue CLI (or use its --shared-cache option via this runner).
"""
import argparse,json,os,pathlib,random,shutil,statistics,subprocess,time
ROOT=pathlib.Path(__file__).resolve().parents[3]
p=argparse.ArgumentParser(description=__doc__)
p.add_argument("hue",type=pathlib.Path)
p.add_argument("--out",type=pathlib.Path,required=True)
p.add_argument("--runs",type=int,default=5)
a=p.parse_args()
hue=a.hue.resolve(); out=a.out.resolve(); out.mkdir(parents=True,exist_ok=True)
rows=[]
rng=random.Random(123)
for i in range(a.runs):
    order=["c","cranelift"]; rng.shuffle(order)
    for backend in order:
        folder=out/f"{i}-{backend}"
        proj=folder/"project"; shutil.copytree(ROOT/"examples"/"inline_buffer",proj,dirs_exist_ok=True)
        original=(proj/"main.hue").read_text()
        # Change one implementation value and the corresponding independent oracle.
        changed=original.replace("42","43")
        assert changed!=original
        env=os.environ.copy()
        env.pop("HUE_CACHE_DIR",None)
        env["LOCALAPPDATA"]=str(folder/"profile")
        env["HOME"]=str(folder/"profile")
        env["XDG_CACHE_HOME"]=str(folder/"profile")
        for phase in ["cold","unchanged","edit","undo"]:
            if phase in ("edit","undo"):
                (proj/"main.hue").write_text(changed if phase=="edit" else original)
            begin=time.perf_counter()
            q=subprocess.run([str(hue),"build",".","--backend",backend,"--json","--timings","--out","run.exe","--shared-cache",str(folder/"cache")],cwd=proj,env=env,capture_output=True,text=True,encoding="utf-8")
            wall=(time.perf_counter()-begin)*1000
            if q.returncode: raise RuntimeError(q.stdout+q.stderr)
            r=json.loads(q.stdout); n=r["native"]; t=r["timings"][0]
            if subprocess.run([str(proj/"run.exe")],cwd=proj).returncode: raise RuntimeError("wrong result")
            rows.append({"run":i,"backend":backend,"phase":phase,"wall_ms":wall,"verify_ms":t["verify_ms"],"codegen_ms":n["codegen_ms"],"link_ms":n["link_ms"],"c_hits":n["c_cache_hits"],"cl_hit":n["cranelift_cache_hit"]})
            (folder/f"{phase}.json").write_text(q.stdout)
for backend in ["c","cranelift"]:
    for phase in ["cold","unchanged","edit","undo"]:
        subset=[r for r in rows if r["phase"]==phase and r["backend"]==backend]
        print(backend,phase,{k:round(statistics.median(r[k] for r in subset),3) for k in ["wall_ms","verify_ms","codegen_ms","link_ms","c_hits","cl_hit"]})
(out/"summary.json").write_text(json.dumps(rows,indent=2))
