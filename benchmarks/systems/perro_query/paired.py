"""Alternate matched old/new compiled spatial query executables."""
import argparse,csv,io,json,statistics,subprocess,time
from pathlib import Path
p=argparse.ArgumentParser(description=__doc__)
p.add_argument("--old",required=True,type=Path);p.add_argument("--new",required=True,type=Path)
p.add_argument("--pairs",type=int,default=5);p.add_argument("--out",required=True,type=Path)
a=p.parse_args()
def run(exe):
    out=subprocess.check_output([str(exe.resolve())],text=True)
    rows=list(csv.DictReader(io.StringIO(out)))
    assert len(rows)==10 and {r["moves"] for r in rows}=={"0","1"},out
    return [dict(moves=int(r["moves"]),candidate=float(r["candidate_ns_per_frame"]),c=float(r["c_ns_per_frame"]),hits=int(r["hits"])) for r in rows]
run(a.old);run(a.new)
rows=[]
for pair in range(a.pairs):
    entries=[("old",a.old),("new",a.new)]
    for label,exe in entries if pair%2==0 else entries[::-1]:
        rows.extend(dict(pair=pair,label=label,**row) for row in run(exe))
    a.out.write_text(json.dumps(rows,indent=2),encoding="utf-8")
for m in (0,1):
    hits={r["hits"] for r in rows if r["moves"]==m};assert len(hits)==1,hits
    for label in ("old","new"):
        subset=[r for r in rows if r["moves"]==m and r["label"]==label]
        print(m,label,"candidate_us",statistics.median(r["candidate"] for r in subset)/1000,
              "paired_C_us",statistics.median(r["c"] for r in subset)/1000,
              "ratio",statistics.median(r["candidate"]/r["c"] for r in subset),"hits",hits)
