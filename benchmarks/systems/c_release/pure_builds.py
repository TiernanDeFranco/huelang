"""Fresh-process pure-Hue Cranelift edit-free build comparison."""
import argparse,json,os,pathlib,random,shutil,statistics,subprocess,time
ROOT=pathlib.Path(__file__).resolve().parents[3]
p=argparse.ArgumentParser(description=__doc__)
p.add_argument("--baseline",type=pathlib.Path,required=True)
p.add_argument("--candidate",type=pathlib.Path,required=True)
p.add_argument("--out",type=pathlib.Path,required=True)
p.add_argument("--runs",type=int,default=7)
a=p.parse_args(); out=a.out.resolve(); out.mkdir(parents=True,exist_ok=True)
rows=[]; work=[]
for case in ["inline_buffer","sparse_store"]:
    for label,hue in [("old",a.baseline.resolve()),("new",a.candidate.resolve())]:
        folder=out/f"{case}-{label}"; shutil.copytree(ROOT/"examples"/case,folder,dirs_exist_ok=True)
        work.append((case,label,hue,folder))
rng=random.Random(20261227)
for _ in range(a.runs):
    cases=["inline_buffer","sparse_store"]; rng.shuffle(cases)
    paired=[]
    for case in cases:
        pair=[w for w in work if w[0]==case]; rng.shuffle(pair); paired.extend(pair)
    for case,label,hue,folder in paired:
        start=time.perf_counter()
        exe=folder/"app.exe"
        q=subprocess.run([str(hue),"build",".","--backend","cranelift","--release","--clean","--out",str(exe),"--timings","--json"],cwd=folder,capture_output=True,text=True,encoding="utf-8")
        elapsed=(time.perf_counter()-start)*1000
        if q.returncode: raise RuntimeError(q.stdout+q.stderr)
        r=json.loads(q.stdout); n=r["native"]; t=r["timings"][0]
        status=subprocess.run([str(exe)],cwd=folder).returncode
        if status != 0: raise RuntimeError(f"{case} wrong exit {status}")
        rows.append({"pair":_,"case":case,"label":label,"wall_ms":elapsed,"verify_ms":t["verify_ms"],"lower_ms":n["lower_ms"],"machine_codegen_ms":n["machine_codegen_ms"],"link_ms":n["link_ms"],"bytes":n["output_bytes"]})
for case in ["inline_buffer","sparse_store"]:
    for label in ["old","new"]:
        subset=[r for r in rows if r["case"]==case and r["label"]==label]
        print(case,label,{k:round(statistics.median(r[k] for r in subset),3) for k in ["wall_ms","verify_ms","lower_ms","machine_codegen_ms","link_ms","bytes"]})
for case in ["inline_buffer","sparse_store"]:
    pairs=[{r["label"]:r for r in rows if r["case"]==case and r["pair"]==i} for i in range(a.runs)]
    print(case,"median paired new/old", {k:round(statistics.median(pair["new"][k]/pair["old"][k] for pair in pairs),3)
                                          for k in ["wall_ms","lower_ms","machine_codegen_ms","verify_ms","link_ms"]})
(out/"summary.json").write_text(json.dumps(rows,indent=2))
