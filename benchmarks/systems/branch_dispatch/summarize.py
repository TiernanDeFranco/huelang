import json,statistics,sys
from pathlib import Path
rows=json.loads(Path(sys.argv[1]).read_text())
for n in (256,2048,8192):
 print(f'{n} commands')
 for v in range(5):
  r={}
  for label in ('old','new'):
   subset=[x for x in rows if x['size']==n and x['variant']==v and x['label']==label]
   r[label]=(statistics.median(x['candidate'] for x in subset)/1000,statistics.median(x['c'] for x in subset)/1000)
  print(v,*(round(x,3) for x in (*r['old'],*r['new'])), 'latency_change_pct',round((r['new'][0]/r['old'][0]-1)*100,1))
