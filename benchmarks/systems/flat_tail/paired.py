"""Alternate two Hue-generated kernels, preserving each executable's paired C reference."""
import argparse,csv,io,json,statistics,subprocess
from pathlib import Path
p=argparse.ArgumentParser(description=__doc__)
p.add_argument("--old",type=Path,required=True);p.add_argument("--new",type=Path,required=True)
p.add_argument("--pairs",type=int,default=5);p.add_argument("--out",type=Path,required=True)
a=p.parse_args()
def run(exe):
    rows=list(csv.DictReader(io.StringIO(subprocess.check_output([str(exe.resolve())],text=True))))
    assert len(rows)==70,rows
    assert {(int(r["size"]),int(r["variant"])) for r in rows}=={(n,v) for n in (1,2,3,5,7,9,15,31,63,127,255,257,8191,8192) for v in range(5)}
    return [dict(size=int(r["size"]),variant=int(r["variant"]),candidate=float(r["candidate_ns"]),c=float(r["c_ns"])) for r in rows]
run(a.old);run(a.new)
rows=[]
for pair in range(a.pairs):
    entries=[("old",a.old),("new",a.new)]
    for label,exe in entries if pair%2==0 else entries[::-1]:
        rows.extend(dict(pair=pair,label=label,**row) for row in run(exe))
    a.out.write_text(json.dumps(rows,indent=2),encoding="utf-8")
for n in (1,2,3,5,7,9,15,31,63,127,255,257,8191,8192):
    for label in ("old","new"):
        rs=[r for r in rows if r["size"]==n and r["label"]==label]
        print(n,label,"candidate_us",statistics.median(r["candidate"] for r in rs)/1000,"paired_C_us",statistics.median(r["c"] for r in rs)/1000,"ratio",statistics.median(r["candidate"]/r["c"] for r in rs))
