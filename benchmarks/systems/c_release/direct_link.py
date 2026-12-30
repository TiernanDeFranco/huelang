import argparse,csv,json,os,re,shutil,statistics as stats,struct,subprocess,time
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument("--old",type=Path,required=True);p.add_argument("--new",type=Path,required=True);p.add_argument("--pairs",type=int,default=5);p.add_argument("--root",type=Path,default=Path("target/perf-probes/c-direct-link"));p.add_argument("--objdump",type=Path,default=Path("C:/msys64/mingw64/bin/objdump.exe"));a=p.parse_args()
base=a.root.resolve()/str(time.time_ns());base.mkdir(parents=True)
env=dict(os.environ);env.pop("HUE_CACHE_DIR",None);env["HUE_STD_PATH"]=str(Path("std").resolve())
hosts={"old":a.old.resolve(),"new":a.new.resolve()}
def pe_header(path):
    b=path.read_bytes();off=struct.unpack_from("<I",b,0x3c)[0];assert b[off:off+4]==b"PE\0\0"; opt=off+24
    machine,sections=struct.unpack_from("<HH",b,off+4);char=struct.unpack_from("<H",b,off+22)[0];assert struct.unpack_from("<H",b,opt)[0]==0x20b
    subsystem,dll=struct.unpack_from("<HH",b,opt+68)
    # Security and ABI-relevant PE header settings and the imported runtime DLLs.
    dump=subprocess.check_output([str(a.objdump),"-p",str(path)],text=True)
    imports=sorted(l.split("DLL Name:",1)[1].strip().lower() for l in dump.splitlines() if "DLL Name:" in l)
    symbols={};name=None
    for line in dump.splitlines():
        if "DLL Name:" in line:name=line.split("DLL Name:",1)[1].strip().lower();symbols.setdefault(name,[])
        elif name:
            hit=re.match(r"\s+[0-9a-fA-F]+\s+(?:<none>|[0-9a-fA-F]+)\s+[0-9a-fA-F]+\s+(\S+)",line)
            if hit:symbols[name].append(hit[1])
    symbols={k:sorted(v) for k,v in symbols.items()}
    return dict(symbols=symbols,machine=machine,subsystem=subsystem,dll_characteristics=dll,coff_characteristics=char,imports=imports,section_count=sections,size=len(b))
rows=[]
for pair in range(a.pairs):
 for case in ("tiny","inline_buffer","sparse_store"):
  for label in ("old","new") if pair%2==0 else ("new","old"):
   root=base/f"{case}-{label}-{pair}";project=root/"project";root.mkdir()
   if case=="tiny":
    project.mkdir();(project/"main.hue").write_text("use std::primitive::min_i32; fn main()->i32 {if min_i32(4,-2)!=-2{return 1;}0}\n")
   else:shutil.copytree(Path("examples")/case,project)
   cache=root/"cache";exe=project/"app.exe"
   for phase in ("clean","cold","warm"):
    args=[str(hosts[label]),"build",str(project),"--backend","c","--release","--clean" if phase=="clean" else "--timings","--json","--out",str(exe),"--shared-cache",str(cache)]
    if phase=="clean":args.append("--timings")
    start=time.perf_counter();proc=subprocess.run(args,env=env,capture_output=True)
    wall=(time.perf_counter()-start)*1000
    if proc.returncode:raise RuntimeError((proc.returncode,proc.stderr.decode(errors="replace"),proc.stdout.decode(errors="replace")))
    result=json.loads(proc.stdout);assert result["ok"] and not result["diagnostics"]
    subprocess.run([str(exe)],check=True,capture_output=True)
    n=result["native"];assert n["link_driver"]==("c-driver" if label=="old" else "direct"),(case,label,n)
    row=dict(pair=pair,case=case,label=label,phase=phase,wall=wall,link=n["link_ms"],compile=n["c_compile_ms"],c_hits=n["c_cache_hits"],pe=pe_header(exe))
    rows.append(row)
    (base/"results.json").write_text(json.dumps(rows,indent=2))
for case in ("tiny","inline_buffer","sparse_store"):
 for phase in ("clean","cold","warm"):
  subsets={lab:[r for r in rows if r["case"]==case and r["phase"]==phase and r["label"]==lab] for lab in hosts}
  print(case,phase,{lab:{k:round(stats.median(r[k] for r in rs),2) for k in ("wall","link","compile")} for lab,rs in subsets.items()})
  for i in range(a.pairs):
   x,y=subsets["old"][i]["pe"],subsets["new"][i]["pe"]
   for k in ("machine","subsystem","dll_characteristics","coff_characteristics","imports","symbols"):
    assert x[k]==y[k],(case,phase,k,x,y)
print(base)
