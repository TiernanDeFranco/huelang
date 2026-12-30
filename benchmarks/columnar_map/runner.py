import subprocess, statistics, random, json
from pathlib import Path
p=Path(__file__).resolve().parent
names={"Hue-C":"map_scan_hue_c.exe","Hue-Cranelift":"map_scan_cl.exe","Rust-HashMap":"map_scan_rust.exe","C-dense-array":"map_scan_c.exe"}
results={n:[] for n in names}
rng=random.Random(427)
for i in range(11):
    order=list(names);rng.shuffle(order)
    for n in order:
        out=subprocess.check_output([str(p/names[n])],text=True).split()
        v=list(map(int,out));assert len(v)==3 and v[2]==33817088,(n,v)
        if i: results[n].append(v[:2])
print(json.dumps({k:{"build_ms":statistics.median(x[0] for x in v)/1e6,"scan_ms":statistics.median(x[1] for x in v)/1e6,"per_scan_us":statistics.median(x[1] for x in v)/1024000,"raw_ns":v} for k,v in results.items()},indent=2))

