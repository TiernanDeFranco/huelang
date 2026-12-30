"""Compile/cache scaling with actual callable, verified scene-style record functions.
Isolated per-run directories, no existing shared cache or project files modified.
"""
import argparse, json, os, pathlib, subprocess, time
p=argparse.ArgumentParser()
p.add_argument("--cli",default="target/debug/hue.exe")
p.add_argument("--sizes",default="16,64,256")
p.add_argument("--trials",type=int,default=3)
p.add_argument("--root",default="target/perf-probes/scene-build-scale")
a=p.parse_args()
cli=pathlib.Path(a.cli).resolve()
base=pathlib.Path(a.root).resolve()/str(time.time_ns())
base.mkdir(parents=True)
timing_keys=("load_ms","lex_ms","parse_ms","resolve_ms","type_ms","verify_ms","cache_ms","lower_ms","machine_codegen_ms","link_ms")
def create(project,modules):
    project.mkdir()
    main=[]
    for m in range(modules):
        name=f"scene_{m}"
        s=["pub struct Point { x:f32, y:f32, z:f32 }"]
        for i in range(16):
            c=(m*16+i)%64+1
            s.append(f"""fn measure_{i}(points:&[Point], n:usize)->f32 req:[n<points.len()] {{
    let v=points[n];
    (v.x + v.y) + v.z + {c}.0
}}""")
        # All 16 calls used in one exact result check, no unused return values.
        s.append("pub fn check()->bool {\n let points=[Point{x:1.0,y:2.0,z:3.0}];")
        for i in range(16):
            c=(m*16+i)%64+1
            s.append(f" if measure_{i}(&points,0)!={c+6}.0 {{return false;}}")
        s.append(" true\n}")
        (project/f"{name}.hue").write_text("\n".join(s)+"\n",encoding="utf-8")
        main.append(f"use {name};")
    main.append("fn main()->i32 {")
    main.extend(f" if !scene_{m}::check(){{return 1;}}" for m in range(modules))
    main.append(" 0\n}")
    (project/"main.hue").write_text("\n".join(main)+"\n",encoding="utf-8")
def build(project, cache, clean=False):
    out=project/("app.exe" if os.name=="nt" else "app")
    cmd=[str(cli),"build",str(project),"--release","--backend","cranelift","--jobs","8","--out",str(out),"--shared-cache",str(cache),"--json","--timings"]
    if clean: cmd.append("--clean")
    start=time.perf_counter()
    run=subprocess.run(cmd,capture_output=True,text=True)
    elapsed=(time.perf_counter()-start)*1000
    if run.returncode: raise RuntimeError(run.stdout+"\n"+run.stderr)
    r=json.loads(run.stdout)
    if subprocess.run([str(out)],capture_output=True).returncode!=0: raise RuntimeError("native oracle failed")
    t=r["timings"][0]; native=r["native"]
    return {"wall_ms":elapsed, **{key:t.get(key,native.get(key)) for key in timing_keys}, "proof_hits":(t["persistent_cache"] or {}).get("hits",0),"proof_misses":(t["persistent_cache"] or {}).get("misses",0), **{key:native.get(key) for key in ("cranelift_cache_hit","functions","output_bytes","object_bytes","optimize_ms")}, "actual_output_bytes":out.stat().st_size, "project_artifact_bytes":sum(f.stat().st_size for f in project.rglob("*") if f.is_file() and f.suffix!=".hue"),
    "cache_bytes":sum(f.stat().st_size for f in cache.rglob("*") if f.is_file()) if cache.exists() else 0}
results=[]
for modules in [int(n) for n in a.sizes.split(",")]:
    root=base/str(modules);root.mkdir()
    for j in range(a.trials):
        left=root/f"tree-a-{j}";right=root/f"tree-b-{j}"
        create(left,modules);create(right,modules)
        audit=json.loads(subprocess.check_output([str(cli),"verify",str(left),"--audit","--deny-trust","--deny-unchecked","--clean","--json"]))
        assert audit["status"]=="VERIFIED" and not audit["diagnostics"]
        obligations=audit["audit"]["summary"]["proven_obligations"]
        original=(left/"scene_0.hue").read_text()
        # Change one implementation expression, preserving the signature and oracle.
        edited=original.replace("(v.x + v.y) + v.z + 1.0","(v.x + v.y) + (v.z + 1.0)",1)
        same=original.replace("(v.x + v.y) + v.z + 1.0","v.x + (v.y + v.z) + 1.0",1)
        assert edited!=original and same!=original and len(same)==len(original)
        cache=root/f"cache-{j}"
        clean=build(left,cache,True)
        cold=build(left,cache)
        warm=build(left,cache)
        other=build(right,cache)
        (left/"scene_0.hue").write_text(same,encoding="utf-8")
        try: same_edit=build(left,cache)
        finally: (left/"scene_0.hue").write_text(original,encoding="utf-8")
        (left/"scene_0.hue").write_text(edited,encoding="utf-8")
        try: edit=build(left,cache)
        finally: (left/"scene_0.hue").write_text(original,encoding="utf-8")
        undo=build(left,cache)
        assert undo["proof_misses"]==0 and undo["cranelift_cache_hit"],undo
        assert warm["proof_misses"]==0 and warm["cranelift_cache_hit"],warm
        assert other["proof_misses"]==0 and other["cranelift_cache_hit"],other
        assert clean["actual_output_bytes"]==warm["actual_output_bytes"]==other["actual_output_bytes"]
        r={"modules":modules,"source_functions":modules*17+1,"proof_obligations":obligations,"trial":j,"clean":clean,"cold_cache":cold,"warm":warm,"cross_checkout":other,"same_length_edit":same_edit,"one_body_edit":edit,"undo":undo}
        results.append(r)
        print(json.dumps(r),flush=True)
        (base/"results.json").write_text(json.dumps(results,indent=2),encoding="utf-8")
print("Results:",base/"results.json")
