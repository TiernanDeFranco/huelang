from pathlib import Path
import sys
p=Path(sys.argv[1]); lines=['use std::collections::key::{hash,equal};','fn main()->i32{']
mask=(1<<64)-1
def mix(n):
 n=((n^(n>>30))*13787848793156543929)&mask;n=((n^(n>>27))*10723151780598845931)&mask;return n^(n>>31)
idx=0
for bits in (8,16,32,64):
 for signed in (False, True):
  lower=-(1<<(bits-1)) if signed else 0;upper=(1<<(bits-1))-1 if signed else (1<<bits)-1
  for x in sorted(set([lower,lower+1,0,1,upper-1,upper]+([-1,-2] if signed else []))):
   ty=('i' if signed else 'u')+str(bits); v=(2*x if x>=0 else 2*(-(x+1))+1) if signed else x
   lines.append(f'    let k{idx}:{ty}={x}; if hash(&k{idx})!={mix(v)} || !equal(&k{idx},&k{idx}) {{return {idx+1};}}');idx+=1
lines += ['    0','}'];p.write_text('\n'.join(lines)+'\n');print('independent scalar oracle cases',idx)
