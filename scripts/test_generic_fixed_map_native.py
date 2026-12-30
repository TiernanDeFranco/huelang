from pathlib import Path
import random, argparse, json, subprocess
parser=argparse.ArgumentParser(description="Compare generic FixedMap with independent Python dictionary operations")
parser.add_argument("hue",type=Path)
args=parser.parse_args()
hue=args.hue.resolve(strict=True)
repo=Path(__file__).resolve().parents[1]
r=random.Random(84291)
root=repo/'target'/'perf-probes'/'generic-fixed-map-oracle';root.mkdir(parents=True,exist_ok=True)
text='''use std::collections::{FixedMap,MapKey};
struct Key { id:i32 }
impl MapKey for Key {fn hash(&self)->u64{3} fn equal(&self,other:&Key)->bool{self.id==other.id}}
'''
for n in range(24):
 capacity=7; model={}; t=f'fn case_{n}()->bool {{\nlet mut map=FixedMap::<Key,i32;7>::new(Key{{id:0}},0);\n'
 for i in range(24):
  k=r.randrange(12); op=r.choice(['insert','insert','remove','get'])
  if op=='insert':
   v=r.randrange(-5000,5001); ok=k in model or len(model)<capacity
   if ok:model[k]=v
   t+=f'if map.insert(Key{{id:{k}}},{v})!={str(ok).lower()}{{return false;}}\n'
  elif op=='remove':
   v=model.pop(k,None);t+=f'let removed_{i}=map.remove(Key{{id:{k}}});\n'
   if v is None:t+=f'if removed_{i}!=None{{return false;}}\n'
   else:t+=f'if removed_{i}==None||removed_{i}.inner()!={v}{{return false;}}\n'
  else:
   v=model.get(k);t+=f'let read_{i}=map.get(Key{{id:{k}}});\n'
   if v is None:t+=f'if read_{i}!=None{{return false;}}\n'
   else:t+=f'if read_{i}==None||read_{i}.inner()!={v}{{return false;}}\n'
  t+=f'if map.len()!={len(model)}{{return false;}}\n'
 for k in range(12):
  v=model.get(k);t+=f'let final_{k}=map.get(Key{{id:{k}}});\n'
  if v is None:t+=f'if final_{k}!=None{{return false;}}\n'
  else:t+=f'if final_{k}==None||final_{k}.inner()!={v}{{return false;}}\n'
 t+='true\n}\n';text+=t
text+='fn main()->i32 {\n'+''.join(f'if !case_{n}(){{return {n+1};}}\n' for n in range(24))+'0\n}\n'
(root/'main.hue').write_text(text)

entry=root/'main.hue'
report=subprocess.run([str(hue),'verify',str(entry),'--audit','--json','--deny-trust','--deny-unchecked'],cwd=repo,capture_output=True,check=True,text=True)
summary=json.loads(report.stdout)['audit']['summary']
assert summary['unverified_obligations']==0 and summary['unchecked_sites']==0,summary
for backend in ('c','cranelift'):
    for release in (False,True):
        command=[str(hue),'run',str(entry),'--backend',backend]
        if release:command.append('--release')
        subprocess.run(command,cwd=repo,check=True)
print(f"PASS 576 deterministic dictionary operations, custom colliding record keys, 24 independent runs, {summary['proven_obligations']} obligations; both native profiles and backends")

