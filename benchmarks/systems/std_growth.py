"""Independent std growth benchmark. Copies the shipped std into disposable
fixture roots; never changes the actual std installation. Compares lazy
source discovery and dead code elimination with 1..1024 extra modules,
and the cost of a single imported module containing 16..4096 functions.
"""
import argparse,json,os,shutil,statistics,subprocess,time
from pathlib import Path

def fixtures(root,stdlib,modules,functions):
    std=root/'std';shutil.copytree(stdlib,std)
    for i in range(modules):
        n=functions if i==0 else 16
        (std/'src'/f'growth_{i:04}.hue').write_text('\n'.join(f'pub fn probe_{j}(x:u32)->u32 req:[x<1000]{{x+{j+1}}}' for j in range(n))+'\n',encoding='utf-8')
    for name,source in [('unused','use std::array::get_i32; fn main()->i32 { let a=[0,1,2]; if get_i32(&a,2)!=2 {return 1;} 0 }'),('selected','use std::growth_0000::probe_0; fn main()->i32 {if probe_0(2)!=3{return 1;}0}')]:
        p=root/name;p.mkdir();(p/'main.hue').write_text(source,encoding='utf-8')
    return std

def measure(cli,std,project,cache,clean,packaged):
    env=dict(os.environ);env.pop('HUE_CACHE_DIR',None)
    if packaged: env.pop('HUE_STD_PATH',None)
    else: env['HUE_STD_PATH']=str(std)
    exe=project/'app.exe'
    args=[str(cli),'build',str(project),'--backend','cranelift','--release','--jobs','8','--shared-cache',str(cache),'--out',str(exe),'--json','--timings','--deny-trusted-c']
    if clean:args.append('--clean')
    start=time.perf_counter();out=subprocess.check_output(args,env=env);wall=(time.perf_counter()-start)*1000
    result=json.loads(out);assert result['ok'] and not result['diagnostics'],result
    subprocess.run([str(exe)],check=True,capture_output=True)
    t=result['timings'][0]; n=result['native']; p=t['persistent_cache'] or {}
    return dict(wall_ms=wall,**{k:t.get(k) for k in ('load_ms','std_discovery_ms','lex_ms','parse_ms','resolve_ms','type_ms','verify_ms','cache_ms','persistent_parse_hits','persistent_type_hits')},**{k:n.get(k) for k in ('functions','output_bytes','object_bytes','optimize_ms','object_cache_key_ms','object_cache_lookup_ms','machine_codegen_ms','link_ms','cranelift_cache_hit')},**{k:p.get(k) for k in ('snapshot_read_ms','snapshot_envelope_ms','snapshot_checksum_ms','snapshot_entries_ms','snapshot_merge_read_ms')},proof_hits=p.get('hits'),proof_misses=p.get('misses'),files_bytes=sum(f.stat().st_size for f in cache.rglob('*') if f.is_file()) if cache.exists() else 0)

def audit(cli,std,project,packaged):
    env=dict(os.environ);env.pop('HUE_CACHE_DIR',None)
    if packaged:env.pop('HUE_STD_PATH',None)
    else:env['HUE_STD_PATH']=str(std)
    result=json.loads(subprocess.check_output([str(cli),'verify',str(project),'--audit','--deny-trust','--deny-unchecked','--clean','--json'],env=env))
    assert result['status']=='VERIFIED' and not result['diagnostics'],result
    functions=result['verification']
    return dict(checked_functions=len(functions),growth_functions=sum('growth_' in x['function'] for x in functions),obligations=result['audit']['summary']['proven_obligations'])

def main():
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('--cli',type=Path,required=True);p.add_argument('--stdlib',type=Path,default=Path('std'));p.add_argument('--root',type=Path,default=Path('target/perf-probes/std-growth'));p.add_argument('--pairs',type=int,default=3);p.add_argument('--packaged',action='store_true');p.add_argument('--cases',nargs='+');a=p.parse_args()
    cli=a.cli.resolve();base=a.root.resolve()/str(time.time_ns());base.mkdir(parents=True)
    cases=[('one_module',1,16),('128_modules',128,16),('1024_modules',1024,16),('one_large_1024',1,1024),('one_large_4096',1,4096)]
    if a.cases:
        cases=[c for c in cases if c[0] in a.cases]
        assert len(cases)==len(a.cases)
    for name,modules,funcs in cases:
        root=base/name;fixtures(root,a.stdlib.resolve(),modules,funcs)
        if a.packaged:
            shutil.copy2(cli,root/"hue.exe")
            (root/"hue-portable.json").write_text("{}",encoding="ascii")
            # Absolute fixture path under the root we just created.
            assert root.resolve().is_relative_to(base.resolve())
            command="New-Item -ItemType Junction -Path '"+str(root/"libexec").replace("'","''")+"' -Target '"+str((cli.parent/"libexec").resolve()).replace("'","''")+"' | Out-Null"
            subprocess.run(["pwsh","-NoProfile","-Command",command],check=True,capture_output=True)
    audits={}
    for name,modules,funcs in cases:
        root=base/name;compiler=root/"hue.exe" if a.packaged else cli
        for mode in ("unused","selected"):
            value=audit(compiler,root/"std",root/mode,a.packaged)
            if a.packaged:assert value["growth_functions"]==(0 if mode=="unused" else funcs),value
            audits[name,mode]=value
    rows=[]
    for trial in range(a.pairs):
        for name,modules,funcs in cases if trial%2==0 else cases[::-1]:
            root=base/name;std=root/'std'
            for mode in ('unused','selected'):
                cache=root/f'cache-{mode}-{trial}';version=root/mode; compiler=root/"hue.exe" if a.packaged else cli
                row=dict(case=name,modules=modules,functions_in_import=funcs,trial=trial,mode=mode,audit=audits[name,mode],clean=measure(compiler,std,version,cache,True,a.packaged),cold=measure(compiler,std,version,cache,False,a.packaged),warm=measure(compiler,std,version,cache,False,a.packaged))
                assert row['warm']['cranelift_cache_hit'],row
                if a.packaged: assert row['warm']['proof_misses']==0,row
                # Unknown replacement libraries contain conditionally verified
                # unused functions; their proofs must not be persisted.
                rows.append(row);print(json.dumps(row),flush=True);(base/'results.json').write_text(json.dumps(rows,indent=2),encoding='utf-8')
    for mode in ('unused','selected'):
        for stage in ('clean','warm'):
            sizes={r[stage]['output_bytes'] for r in rows if r['mode']==mode};functions={r[stage]['functions'] for r in rows if r['mode']==mode};print(mode,stage,'output_sizes',sizes,'reachable_functions',functions)
            assert len(sizes)==1 and len(functions)==1,(mode,stage,sizes,functions)
    print(base/'results.json')
if __name__=='__main__':main()
