"""Compare content-identical tool fingerprint builds using two Hue CLIs.

Both hosts must have equivalent optimization profiles and matching bundled tools.
Use the same shared cache for cold, relocate, edit, undo; each arm/run isolates it.
"""
import argparse, json, os, pathlib, random, shutil, statistics, subprocess, time

root = pathlib.Path(__file__).resolve().parents[3]
p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--baseline', type=pathlib.Path, required=True)
p.add_argument('--candidate', type=pathlib.Path, required=True)
p.add_argument('--out', type=pathlib.Path, required=True)
p.add_argument('--runs', type=int, default=5)
p.add_argument('--jobs', type=int, default=2)
a = p.parse_args()
out = a.out.resolve(); out.mkdir(parents=True, exist_ok=True)
env = dict(os.environ, HUE_STD_PATH=str(root/'std')); env.pop('HUE_CACHE_DIR', None)
rows=[]; rng=random.Random(20261227)
for run in range(a.runs):
    arms=[('old',a.baseline.resolve()),('new',a.candidate.resolve())]; rng.shuffle(arms)
    for label, cli in arms:
        run_dir=out/f'{run}-{label}'; project=run_dir/'project'; relocated=run_dir/'relocated'; cache=run_dir/'cache'
        for d in [project,relocated]: shutil.copytree(root/'examples'/'inline_buffer', d, dirs_exist_ok=True)
        original=(relocated/'main.hue').read_text(); changed=original.replace('42','43'); assert changed!=original
        for phase, cwd in [('cold',project),('relocated',relocated),('edit',relocated),('undo',relocated)]:
            if phase in ['edit','undo']: (cwd/'main.hue').write_text(changed if phase=='edit' else original)
            start=time.perf_counter()
            q=subprocess.run([str(cli),'build','.','--backend','c','--jobs',str(a.jobs),'--shared-cache',str(cache),'--out','app.exe','--timings','--json'],cwd=cwd,env=env,text=True,capture_output=True,encoding='utf-8')
            wall=(time.perf_counter()-start)*1000
            if q.returncode: raise RuntimeError(q.stdout+q.stderr)
            data=json.loads(q.stdout); n=data['native']; assert subprocess.run([str(cwd/'app.exe')],cwd=cwd).returncode==0
            if phase in ['relocated','undo']: assert n['c_cache_hits']>0, n
            rows.append(dict(run=run,label=label,phase=phase,wall_ms=wall,c_compile_ms=n['c_compile_ms'],link_ms=n['link_ms'],hits=n['c_cache_hits'],bytes=n['output_bytes']))
            (run_dir/f'{phase}.json').write_text(q.stdout)
for phase in ['cold','relocated','edit','undo']:
    for label in ['old','new']:
        sub=[r for r in rows if r['phase']==phase and r['label']==label]
        print(phase,label,{k:round(statistics.median(r[k] for r in sub),3) for k in ['wall_ms','c_compile_ms','link_ms','hits','bytes']})
    pairs=[{r['label']:r for r in rows if r['phase']==phase and r['run']==i} for i in range(a.runs)]
    print('paired new/old',phase,{k:round(statistics.median(p['new'][k]/p['old'][k] for p in pairs),4) for k in ['wall_ms','c_compile_ms']})
(out/'summary.json').write_text(json.dumps(rows,indent=2))
