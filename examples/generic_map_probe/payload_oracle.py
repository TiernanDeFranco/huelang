from pathlib import Path
import json,sys
p=Path(sys.argv[1])
s=(Path(__file__).parent/'main.hue').read_text(encoding='utf-8-sig').split('fn main()->i32')[0]
s += '''struct Cell { row:u64,col:u64 }
impl MapKey for Cell {
    fn hash(&self)->u64 { self.row }
    fn equal(&self,other:&Cell)->bool { self.row==other.row&&self.col==other.col }
}
struct Payload { id:u64,active:bool }
fn custom_payload()->i32 {
    let key=Cell{row:1,col:42};let keys:[Cell;2]=[Cell{row:1,col:11},key];
    let mut vals:[Payload;2]=[Payload{id:10,active:false},Payload{id:42,active:true}];
    let dense:[usize;3]=[1,0,1];let tags:[u8;3]=[0,1,1];
    let res:Option<Payload>=lookup(&key,&keys,&vals,&dense,&tags);
    match res { Some(v)=>{if v.id!=42||!v.active{return 1;}},None=>{return 2;} };
    let miss=Cell{row:1,col:99};let result:Option<Payload>=lookup(&miss,&keys,&vals,&dense,&tags);
    match result { Some(_)=>{return 3;},None=>{} };
    let index=find_index(&key,&keys,&dense,&tags); let old:Option<Payload>=match index {Some(i)=>replace_at(&mut vals,i,Payload{id:100,active:false}),None=>None};
    match old {Some(v)=>{if v.id!=42||!v.active{return 4;}},None=>{return 5;}};
    if vals[1].id!=100||vals[1].active||vals[0].id!=10{return 6;}
    let index=find_index(&miss,&keys,&dense,&tags); let no:Option<Payload>=match index {Some(i)=>replace_at(&mut vals,i,Payload{id:200,active:true}),None=>None};
    match no {Some(_)=>{return 7;},None=>{}};
    if vals[0].id!=10||vals[1].id!=100{return 8;}0
}'''
cases=json.loads((p/'chunk-oracle.json').read_text())
def cell(q):return f'Cell{{row:{q[0]},col:{q[1]}}}'
def arr(items):return '['+','.join(map(str,items))+']'
for n,c in enumerate(cases):
 key=c['query'];keys=c['keys'];dense=c['dense'];tags=c['tags'];found,_,valid=c['expected'];cap=len(tags);idx=dense[found] if valid and found<cap else None
 s+=f'\nfn case_{n}()->bool{{\n let key={cell(key)};\n let keys:[Cell;{len(keys)}]=['+','.join(map(cell,keys))+f'];\n let dense:[usize;{len(dense)}]={arr(dense)}; let tags:[u8;{cap}]={arr(tags)};\n let mut values:[u64;{len(keys)}]={arr([1000+i*3 for i in range(len(keys))])};\n let r:Option<u64>=lookup(&key,&keys,&values,&dense,&tags);\n let pos=find_index(&key,&keys,&dense,&tags);\n'
 if idx is None:
  s+=' match r {Some(_)=>{return false;},None=>{}}; match pos {Some(_)=>{return false;},None=>{}};\n'
 else:
  s+=f' match r {{Some(v)=>{{if v!={1000+idx*3}{{return false;}}}},None=>{{return false;}}}};\n match pos {{Some(i)=>{{if i!={idx}{{return false;}}}},None=>{{return false;}}}};\n'
 s+=' let old:Option<u64>=match pos {Some(i)=>replace_at(&mut values,i,999999),None=>None};\n'
 if idx is None:s+=' match old {Some(_)=>{return false;},None=>{}};\n'
 else:s+=f' match old {{Some(v)=>{{if v!={1000+idx*3}{{return false;}}}},None=>{{return false;}}}};\n'
 for i in range(len(keys)):
  val=999999 if i==idx else 1000+i*3
  s+=f' if values[{i}]!={val}{{return false;}}\n'
 s+=' true\n}\n'
s+='\nfn mismatched()->bool{let key=Cell{row:0,col:4};let keys:[Cell;1]=[key];let empty:[u16;0]=[];let dense:[usize;1]=[0];let tags:[u8;1]=[1];let r:Option<u16>=lookup(&key,&keys,&empty,&dense,&tags);let mut one:[u16;1]=[6];let bad=replace_at(&mut one,1,9);match r {Some(_)=>{return false;},None=>{}};match bad {Some(_)=>{return false;},None=>{}};one[0]==6}\nfn main()->i32{\n'
for i in range(len(cases)):s+=f'if !case_{i}(){{return {i+1};}}\n'
s+='if !mismatched(){return 77;}if custom_payload()!=0{return 78;}0\n}\n'
(p/'payload-oracle.hue').write_text(s,encoding='utf8')
print(len(cases)+2)
