from pathlib import Path
import random,json,sys
p=Path(sys.argv[1]) if len(sys.argv)>1 else Path.cwd(); p.mkdir(parents=True,exist_ok=True); rng=random.Random(20261229)
s=(Path(__file__).parent/'main.hue').read_text(encoding='utf-8-sig'); s=s[:s.index('fn main()->i32')]
s += '''\nstruct Cell { row:u64,col:u64 }\nimpl MapKey for Cell {\n    fn hash(&self)->u64 {self.row}\n    fn equal(&self,other:&Cell)->bool {self.row==other.row && self.col==other.col}\n}\n'''
cases=[]
def expected(query,keys,dense,tags):
 cap=len(tags)
 if not cap or len(dense)!=cap:return (cap,cap,False)
 vacant=cap
 for probe in range(cap):
  slot=(query[0]+probe)%cap;tag=tags[slot]
  if tag==1:
   if dense[slot]>=len(keys):return (cap,cap,False)
   if keys[dense[slot]]==query:return(slot,vacant,True)
  elif tag in (0,2):
   if vacant==cap:vacant=slot
   if tag==0:return(cap,vacant,True)
  else:return(cap,cap,False)
 return cap,vacant,True
def emit(query,keys,dense,tags):
 global s
 n=len(cases);want=expected(query,keys,dense,tags);cases.append(dict(query=query,keys=keys,dense=dense,tags=tags,expected=want))
 def cell(q):return f'Cell{{row:{q[0]},col:{q[1]}}}'
 def arr(items):return '['+','.join(map(str,items))+']'
 s+=f'\nfn case_{n}()->bool{{\n let key={cell(query)};\n let keys:[Cell;{len(keys)}]=['+','.join(map(cell,keys))+f'];\n let dense:[usize;{len(dense)}]={arr(dense)};\n let tags:[u8;{len(tags)}]={arr(tags)};\n let r=scan(&key,&keys,&dense,&tags);r.found=={want[0]} && r.vacant=={want[1]} && r.valid=={str(want[2]).lower()}\n}}\n'
for cap in (1,8,9,17,32,65,129,257):
 k=(cap-1,999);keys=[(k[0],i) for i in range(cap)];dense=list(range(cap));tags=[1]*cap
 for variant in range(8):
  a=keys.copy();d=dense.copy();t=tags.copy();start=k[0]%cap
  if variant==0:a[start]=k
  elif variant==1:a[(start+cap-1)%cap]=k
  elif variant==2:pass # full, absent
  elif variant==3:t[start]=2;a[(start+cap-1)%cap]=k if cap>1 else a[start]
  elif variant==4:t[(start+cap//2)%cap]=0
  elif variant==5:t[(start+cap//2)%cap]=3
  elif variant==6:d[(start+cap//2)%cap]=cap
  elif variant==7:t[start]=2;t[(start+cap-1)%cap]=0
  emit(k,a,d,t)
# deterministic randomized tag/entry arrays, all independently scanned
for cap in (23,79,131):
 for iteration in range(4):
  q=(rng.randrange(cap*2),999);keys=[(q[0],j) for j in range(cap)];dense=list(range(cap));rng.shuffle(dense);tags=[rng.choice((1,1,1,2,0)) for _ in range(cap)];keys[rng.randrange(cap)]=q;emit(q,keys,dense,tags)
s+='\nfn main()->i32{\n'
for i in range(len(cases)):s+=f' if !case_{i}(){{return {i+1};}}\n'
s+='0\n}\n';(p/'chunk-oracle.hue').write_text(s);(p/'chunk-oracle.json').write_text(json.dumps(cases));print(len(cases))

