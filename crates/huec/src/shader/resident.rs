//! Typed proof for the first GPU-resident compute profile. No CPU map ABI is
 //! inferred from a shader's body; only explicit entry-point/storage types.
use super::{Source, ShaderError, checked, emit_words, write_stage};
use naga::{AddressSpace, ArraySize, Binding, BinaryOperator, BuiltIn, Expression as E,
    Function, GlobalVariable, Handle, Literal, Module, Scalar, ScalarKind, ShaderStage,
    Statement as S, StorageAccess, Type, TypeInner, VectorSize};
use serde_json::{Value,json};
use std::fmt::Write;

const MAX_BINDINGS:usize=8;
const MAX_BYTES:u32=256*1024*1024;
const MAX_INVOCATIONS:u32=16*1024*1024;
const MAX_GROUPS:u32=65535;
const MAGIC:u32=0x31524348; // HCR1
const READ:u32=1;
const WRITE:u32=2;

pub(super) struct Resident {
    pub module:Module,
    pub reflection:Reflection,
}
pub(super) struct Reflection {
    pub width:u32,
    pub extent:u32,
    slots:Vec<Slot>,
}
struct Slot {
    global:Handle<GlobalVariable>,
    name:String,
    access:u32,
    stride:u32,
    count:u32,
    bytes:u32,
    layout:u64,
}
#[derive(Clone,Copy)]
pub(super) enum ArtifactBackend { Vulkan, D3d12 }
impl ArtifactBackend {
    fn wire(self)->u32{match self{Self::Vulkan=>1,Self::D3d12=>2}}
    fn name(self)->&'static str{match self{Self::Vulkan=>"vulkan",Self::D3d12=>"d3d12"}}
}
impl Reflection {
    pub fn roles(&self)->impl Iterator<Item=u32>+'_ {self.slots.iter().map(|s|s.access)}
    pub fn packet(&self, code:&[u32])->Vec<u32>{self.packet_for(code,ArtifactBackend::Vulkan)}
    pub fn packet_for(&self, code:&[u32],backend:ArtifactBackend)->Vec<u32>{
        // 32-bit words: magic, schema, backend, width, extent,
        // binding count, stage word count, reserved; then each dense slot
        // [slot,access,stride,count,min_bytes,layout low,layout high].
        let mut words=vec![MAGIC,1,backend.wire(),self.width,self.extent,self.slots.len() as u32,code.len() as u32,0];
        for (i,s) in self.slots.iter().enumerate(){
            words.extend([i as u32,s.access,s.stride,s.count,s.bytes,s.layout as u32,(s.layout>>32) as u32]);
        }
        words.extend_from_slice(code);words
    }
    pub fn report(&self)->Value{self.report_for(ArtifactBackend::Vulkan)}
    pub fn report_for(&self,backend:ArtifactBackend)->Value{
        json!({"kind":"resident_compute","artifact":"HCR1","backend":backend.name(),
            "resource_abi":"resident_storage_v1","workgroup_size":self.width,"dispatch_extent":self.extent,
            "bindings":self.slots.iter().enumerate().map(|(i,s)|json!({
                "slot":i,"name":s.name,"access":if s.access==READ{"read"}else{"read_write"},
                "stride":s.stride,"count":s.count,"min_bytes":s.bytes,"layout_id":format!("{:016x}",s.layout)
            })).collect::<Vec<_>>()})
    }
    pub fn generated(&self,words:&[u32])->String{self.generated_for(words,ArtifactBackend::Vulkan)}
    pub fn generated_for(&self,words:&[u32],backend:ArtifactBackend)->String{
        let mut out=String::new();
        emit_words(&mut out,"compute","artifact",&self.packet_for(words,backend));
        writeln!(out,"pub fn workgroup_size() -> u32 {{ {} }}",self.width).unwrap();
        writeln!(out,"pub fn dispatch_extent() -> u32 {{ {} }}",self.extent).unwrap();
        out
    }
}
impl Resident {
    pub fn compile(self,source:&Source)->Result<super::compute::Kernel,ShaderError>{
        let words=write_stage(self.module,source,ShaderStage::Compute)?;
        if words.len()>2*1024*1024{return Err(source.error(0,"resident compute stage exceeds 8 MiB"));}
        let hue=self.reflection.generated(&words);
        if hue.len()>16*1024*1024{return Err(source.error(0,"resident compute module exceeds 16 MiB"));}
        Ok(super::compute::Kernel{hue,words,width:self.reflection.width,resident:Some(self.reflection)})
    }
}

fn u32_const(module:&Module,f:&Function,e:Handle<E>)->Option<u32>{
    match f.expressions[e]{
        E::Literal(Literal::U32(v))=>Some(v),
        E::Constant(c)=>match module.global_expressions[module.constants[c].init]{
            E::Literal(Literal::U32(v))=>Some(v),_=>None,
        },_=>None,
    }
}
fn own_index(f:&Function,e:Handle<E>)->bool{
    matches!(f.expressions[e],E::AccessIndex{base,index:0}
        if matches!(f.expressions[base],E::FunctionArgument(0)))
}
fn scalar(s:Scalar)->Option<u8>{
    if s.width!=4{return None;}
    match s.kind{ScalarKind::Uint=>Some(1),ScalarKind::Sint=>Some(2),ScalarKind::Float=>Some(3),_=>None}
}
// WGSL host-shareable scalar/vector natural sizes and alignments, explicitly
// encoded before hashing. A vec3's size is 12 but its alignment is 16.
fn leaf(inner:&TypeInner,h:&mut blake3::Hasher)->Option<(u32,u32)>{
    match *inner{
        TypeInner::Scalar(s)=>{h.update(&[scalar(s)?,1]);Some((4,4))}
        TypeInner::Vector{size,scalar:s}=>{
            let n=size as u32;
            h.update(&[scalar(s)?,n as u8]);
            Some((4*n,if n==2{8}else{16}))
        }
        _=>None,
    }
}
fn layout(module:&Module,base:Handle<Type>,stride:u32,count:u32)->Option<u64>{
    let mut h=blake3::Hasher::new();h.update(b"HueSL.resident.storage.v1\0");
    h.update(&stride.to_le_bytes());h.update(&count.to_le_bytes());
    let (size,align)=match &module.types[base].inner{
        TypeInner::Struct{members,span}=>{
            if members.is_empty()||members.len()>64{return None;}
            h.update(&[4]);h.update(&span.to_le_bytes());h.update(&(members.len() as u32).to_le_bytes());
            let (mut end,mut align)=(0,4);
            for member in members{
                if member.binding.is_some(){return None;}
                h.update(&member.offset.to_le_bytes());
                let (size,a)=leaf(&module.types[member.ty].inner,&mut h)?;
                if member.offset<end||member.offset%a!=0{return None;}
                end=member.offset.checked_add(size)?;align=align.max(a);
            }
            if *span<end||*span%align!=0{return None;}(*span,align)
        }
        other=>leaf(other,&mut h)?,
    };
    if stride<size||stride%align!=0||stride%4!=0{return None;}
    Some(u64::from_le_bytes(h.finalize().as_bytes()[..8].try_into().unwrap()))
}

#[derive(Clone,Copy)]
enum Index{Own,Constant(u32)}
// The Naga validator supplies the actual resolved type, including pointers
// to vector components represented without an arena type handle. No inference
// from a source spelling or an expression's opcode alone.
fn pointer_type(info:&naga::valid::FunctionInfo,module:&Module,e:Handle<E>)->bool{
    matches!(info[e].ty.inner_with(&module.types),TypeInner::Pointer{..}|TypeInner::ValuePointer{..})
}
fn path(module:&Module,f:&Function,slots:&[Slot],mut e:Handle<E>)->Option<(usize,Index)>{
    // The supported pointee is a root array element or a static flat
    // record/vector projection. Naga validation checked every static field.
    let mut chain=[(Index::Constant(0),false);3];
    let mut len=0;
    let global=loop{
        match f.expressions[e]{
            E::GlobalVariable(g)=>break g,
            E::Access{base,index}=>{
                let index=if own_index(f,index){Index::Own}else{Index::Constant(u32_const(module,f,index)?)};
                *chain.get_mut(len)?=(index,false);len+=1;e=base;
            }
            E::AccessIndex{base,index}=>{
                *chain.get_mut(len)?=(Index::Constant(index),true);len+=1;e=base;
            }
            _=>return None,
        }
    };
    let slot=slots.iter().position(|s|s.global==global)?;
    let last=len.checked_sub(1)?;
    let (index,_)=chain[last];
    if chain[..last].iter().any(|(_,static_index)|!*static_index){return None;}
    if let Index::Constant(i)=index && (i>=slots[slot].count||slots[slot].access&WRITE!=0){return None;}
    Some((slot,index))
}
fn guard(module:&Module,f:&Function)->Option<(u32,usize)>{
    for (i,statement) in f.body.iter().enumerate(){
        match statement{
            S::Emit(range)=>{
                // Before the guard no load, storage address construction,
                // helper call or arbitrary expression may execute.
                for e in range.clone(){
                    match f.expressions[e]{
                        E::FunctionArgument(0)|E::Literal(_)|E::Constant(_)=>{},
                        E::AccessIndex{base,index:0} if matches!(f.expressions[base],E::FunctionArgument(0))=>{},
                        E::Binary{op:BinaryOperator::GreaterEqual,left,right}
                            if own_index(f,left)&&u32_const(module,f,right).is_some()=>{},
                        _=>return None,
                    }
                }
            }
            S::If{condition,accept,reject}=>{
                if !reject.is_empty()||accept.len()!=1||!matches!(accept[0],S::Return{value:None}){return None;}
                let E::Binary{op:BinaryOperator::GreaterEqual,left,right}=f.expressions[*condition]else{return None;};
                if !own_index(f,left){return None;}
                return Some((u32_const(module,f,right)?,i));
            }
            _=>return None,
        }
    }
    None
}
fn statements(module:&Module,f:&Function,slots:&[Slot],body:&[S],writes:&mut [bool],emitted:&mut [bool],depth:u32)->bool{
    if depth>32{return false;}
    for s in body{
        match s{
            S::Emit(range)=>for h in range.clone(){
                let Some(seen)=emitted.get_mut(h.index())else{return false;};
                if *seen{return false;}
                *seen=true;
            },
            S::Return{value:None}=>{},
            S::Store{pointer,..}=>{
                let Some((slot,Index::Own))=path(module,f,slots,*pointer)else{return false;};
                if slots[slot].access&WRITE==0{return false;}
                writes[slot]=true;
            }
            S::If{accept,reject,..}=>{
                if !statements(module,f,slots,accept,writes,emitted,depth+1)||!statements(module,f,slots,reject,writes,emitted,depth+1){return false;}
            }
            S::Block(b)=>if !statements(module,f,slots,b,writes,emitted,depth+1){return false;},
            // In particular no Call, Atomic, WorkGroupUniformLoad, barrier,
            // loop, texture store or pointer escape.
            _=>return false,
        }
    }
    true
}
fn prove(module:&Module,info:&naga::valid::ModuleInfo,source:&Source)->Result<Reflection,ShaderError>{
    let fail=|message:&str|source.error(0,format!("resident compute: {message}"));
    if module.entry_points.len()!=1||!module.overrides.is_empty()||!module.functions.is_empty(){
        return Err(fail("requires one compute entry, no helper calls/functions or overrides in this profile"));
    }
    let ep=&module.entry_points[0];let f=&ep.function;
    let width=ep.workgroup_size[0];
    if ep.stage!=ShaderStage::Compute||!(1..=256).contains(&width)||
       ep.workgroup_size!=[width,1,1]||ep.workgroup_size_overrides.is_some()||
       f.arguments.len()!=1||f.result.is_some()||!f.local_variables.is_empty()||
       f.arguments[0].binding!=Some(Binding::BuiltIn(BuiltIn::GlobalInvocationId))||
       !matches!(module.types[f.arguments[0].ty].inner,TypeInner::Vector{size:VectorSize::Tri,scalar:Scalar::U32}){
        return Err(fail("expected @compute @workgroup_size(1..256) fn entry(@builtin(global_invocation_id) id: vec3u), with immutable locals"));
    }
    let (extent,guard_at)=guard(module,f).ok_or_else(||fail("first operation must guard if id.x >= Nu { return; }, before any storage access"))?;
    if !(1..=MAX_INVOCATIONS).contains(&extent)||1+(extent-1)/width>MAX_GROUPS{
        return Err(fail("guard extent exceeds the bounded one-dimensional dispatch"));
    }
    let mut slots=Vec::<(u32,Slot)>::new();
    for (global,g) in module.global_variables.iter(){
        let (AddressSpace::Storage{access},Some(binding))=(g.space,g.binding)else{
            return Err(fail("only explicitly bound fixed storage arrays are supported"));
        };
        let access=if access==StorageAccess::LOAD{READ}else if access==(StorageAccess::LOAD|StorageAccess::STORE){READ|WRITE}
            else{return Err(fail("storage access must be read or read_write"));};
        if binding.group!=0||binding.binding>=MAX_BINDINGS as u32||slots.iter().any(|(i,_)|*i==binding.binding){
            return Err(fail("storage bindings must be unique dense group(0) slots 0..7"));
        }
        let TypeInner::Array{base,size:ArraySize::Constant(count),stride}=module.types[g.ty].inner else{
            return Err(fail("storage requires a fixed array of supported scalar/vector/flat-record values"));
        };
        let count=count.get();
        let bytes=stride.checked_mul(count).filter(|n|*n!=0&&*n<=MAX_BYTES)
            .ok_or_else(||fail("storage extent exceeds the bounded byte layout"))?;
        let layout=layout(module,base,stride,count).ok_or_else(||fail("unsupported storage element layout or alignment"))?;
        if access&WRITE!=0&&count<extent{return Err(fail("writable array is smaller than the guarded invocation extent"));}
        slots.push((binding.binding,Slot{global,name:g.name.clone().ok_or_else(||fail("unnamed storage"))?,access,stride,count,bytes,layout}));
    }
    slots.sort_by_key(|(i,_)|*i);
    if slots.is_empty()||slots.iter().enumerate().any(|(i,(slot,_))|i as u32!=*slot){
        return Err(fail("storage bindings must be dense beginning at slot zero"));
    }
    let slots=slots.into_iter().map(|(_,s)|s).collect::<Vec<_>>();
    let mut reads=vec![false;slots.len()];
    let mut writes=vec![false;slots.len()];
    let mut emitted=vec![false;f.expressions.len()];
    if !statements(module,f,&slots,&f.body[guard_at+1..],&mut writes,&mut emitted,0){
        return Err(fail("writes must address their own id.x element, without calls, atomics, loops or shared state"));
    }
    let info=info.get_entry_point(0);
    for (h,e) in f.expressions.iter(){
        // Naga's evaluation-time rules implicitly evaluate only literals,
        // constants, zero values and variable/argument addresses. Other
        // expressions require a unique Emit in their validated scope.
        // Independently require every storage load and access address to
        // have that Emit strictly after the top-level returning guard.
        // The implicit GlobalVariable address itself does not read memory.
        if pointer_type(info,module,h){
            match *e{
                E::GlobalVariable(g) if slots.iter().any(|s|s.global==g)=>{},
                E::Access{..}|E::AccessIndex{..}=>{
                    if !emitted[h.index()]{return Err(fail("storage address is not dominated by the invocation guard"));}
                    let Some((slot,index))=path(module,f,&slots,h)else{return Err(fail("unproved storage address or cross-invocation writable access"));};
                    if matches!(index,Index::Own)&&slots[slot].count<extent{return Err(fail("storage address array is smaller than the guarded invocation extent"));}
                }
                _=>return Err(fail("only explicit storage access-chain pointers are supported")),
            }
            continue;
        }
        match *e{
            E::Load{pointer}=>{
                if !emitted[h.index()]{return Err(fail("storage load is not dominated by the invocation guard"));}
                if !pointer_type(info,module,pointer)||
                   !matches!(info[h].ty.inner_with(&module.types),TypeInner::Scalar(_)|TypeInner::Vector{..}|TypeInner::Struct{..}){
                    return Err(fail("whole-array or non-value storage loads are unsupported"));
                }
                let (slot,index)=path(module,f,&slots,pointer).ok_or_else(||fail("unproved storage read: use id.x or an in-range constant on read-only storage"))?;
                if matches!(index,Index::Own)&&slots[slot].count<extent{return Err(fail("read array is smaller than the guarded invocation extent"));}
                reads[slot]=true;
            }
            E::Compose{ref components,..}=>{
                if components.iter().any(|v|pointer_type(info,module,*v)){return Err(fail("pointer composition is unsupported"));}
            }
            E::Select{condition,accept,reject}=>{
                if [condition,accept,reject].into_iter().any(|v|pointer_type(info,module,v)){
                    return Err(fail("pointer selection is unsupported"));
                }
            }
            E::Access{..}=>return Err(fail("dynamic value indexing is not supported in this profile")),
            E::Literal(_)|E::Constant(_)|E::ZeroValue(_)|E::AccessIndex{..}|
            E::Splat{..}|E::Swizzle{..}|E::FunctionArgument(0)|
            E::Unary{..}|E::Binary{..}|E::Relational{..}|E::Math{..}|E::As{..}=>{},
            _=>return Err(fail("unsupported expression or pointer escape")),
        }
    }
    if !writes.iter().any(|v|*v)||slots.iter().enumerate().any(|(i,s)|
        if s.access&WRITE!=0{!writes[i]}else{!reads[i]}){
        return Err(fail("each reflected read binding must be read and each writable binding written"));
    }
    Ok(Reflection{width,extent,slots})
}
pub(super) fn lower(source:&Source)->Result<Resident,ShaderError>{
    let module=naga::front::wgsl::parse_str(&source.text).map_err(|e|{
        let at=e.labels().find_map(|(s,_)|s.to_range()).map_or(0,|r|r.start);
        source.error(at,e.message())
    })?;
    let info=checked(&module,source)?;
    let reflection=prove(&module,&info,source)?;
    Ok(Resident{module,reflection})
}

#[cfg(test)]
mod tests {
    use super::*;
    const FIRST:&str=r#"
struct Row { pos:vec2f, color:vec4f, age:u32, }
@group(0) @binding(0) var<storage,read> seed:array<Row,35>;
@group(0) @binding(1) var<storage,read_write> moved:array<Row,35>;
@compute @workgroup_size(7) fn advance(@builtin(global_invocation_id) id:vec3u) {
    if id.x >= 35u { return; }
    let input=seed[id.x];
    moved[id.x]=Row(input.pos+vec2f(0.25,0.5),input.color,input.age+1u);
}
"#;
    const SECOND:&str=r#"
struct Row { pos:vec2f, color:vec4f, age:u32, }
@group(0) @binding(0) var<storage,read> moved:array<Row,35>;
@group(0) @binding(1) var<storage,read_write> final_rows:array<Row,35>;
@compute @workgroup_size(8) fn shade(@builtin(global_invocation_id) id:vec3u) {
    if id.x >= 35u { return; }
    let input=moved[id.x];
    final_rows[id.x]=Row(input.pos,input.color*vec4f(0.5,1.0,0.25,1.0),input.age);
    if input.age > 1u { final_rows[id.x].age=input.age+2u; }
}
"#;
    fn source(s:&str)->Source{Source::file("resident.huesl".into(),s.into())}
    #[test]
    fn typed_records_and_distinct_entry_packets(){
        let a=source(FIRST);let b=source(SECOND);
        let a=lower(&a).unwrap().compile(&a).unwrap();
        let b=lower(&b).unwrap().compile(&b).unwrap();
        let ra=a.resident.as_ref().unwrap();let rb=b.resident.as_ref().unwrap();
        assert_eq!(ra.slots.len(),2);assert_eq!(ra.extent,35);assert_eq!(ra.width,7);
        assert_eq!(rb.extent,35);assert_eq!(rb.width,8);
        for r in [ra,rb]{
            assert_eq!([r.slots[0].access,r.slots[1].access],[READ,READ|WRITE]);
            for slot in &r.slots{assert_eq!((slot.stride,slot.count,slot.bytes),(48,35,1680));}
            assert_eq!(r.slots[0].layout,r.slots[1].layout);
        }
        assert_eq!(ra.slots[1].layout,rb.slots[0].layout);
        assert_ne!(a.words,b.words);
        let packet=ra.packet(&a.words);
        assert_eq!(&packet[..8],&[MAGIC,1,1,7,35,2,a.words.len() as u32,0]);
        assert_eq!(&packet[8..13],&[0,READ,48,35,1680]);
        assert_eq!(&packet[15..20],&[1,READ|WRITE,48,35,1680]);
        assert_eq!(packet[22],0x07230203);
        assert!(a.hue.contains("pub fn compute_artifact()")&&!a.hue.contains("run_cpu"));
    }
    #[test]
    fn guard_and_storage_path_fail_closed(){
        for (case,text) in [
            ("no guard",FIRST.replace("if id.x >= 35u { return; }","")),
            ("load before guard",FIRST.replace("if id.x >= 35u { return; }\n    let input=seed[id.x];","let input=seed[id.x];\n    if id.x >= 35u { return; }")),
            ("wrong guard",FIRST.replace("id.x >= 35u","id.x > 35u")),
            ("wrong axis",FIRST.replace("id.x >= 35u","id.y >= 35u")),
            ("short write array",FIRST.replace("moved:array<Row,35>","moved:array<Row,34>")),
            ("short read array",FIRST.replace("seed:array<Row,35>","seed:array<Row,34>")),
            ("dynamic neighbor read",FIRST.replace("seed[id.x]","seed[id.x+1u]")),
            ("dynamic neighbor write",FIRST.replace("moved[id.x]","moved[id.x+1u]")),
            ("same shared write",FIRST.replace("moved[id.x]","moved[0]")),
            ("cross invocation writable read",FIRST.replace("let input=seed[id.x];","let input=seed[id.x]; let old=moved[0];").replace("input.age+1u","input.age+old.age")),
            ("gap",FIRST.replace("@binding(1)","@binding(2)")),
            ("wrong group",FIRST.replace("@group(0) @binding(1)","@group(1) @binding(1)")),
            ("dynamic array",FIRST.replace("seed:array<Row,35>","seed:array<Row>")),
            ("writable unused",FIRST.replace("moved[id.x]=Row(input.pos+vec2f(0.25,0.5),input.color,input.age+1u);","")),
            ("non-1D",FIRST.replace("workgroup_size(7)","workgroup_size(7,2,1)")),
            ("mutable local",FIRST.replace("let input=seed[id.x];","var input=seed[id.x];")),
            ("conditional guard",FIRST.replace("if id.x >= 35u { return; }","if id.x >= 35u { if id.y>0u { return; } }")),
            ("read condition before guard",FIRST.replace("if id.x >= 35u { return; }","if seed[id.x].age==0u { return; } if id.x >= 35u { return; }")),
            ("pointer before guard",FIRST.replace("if id.x >= 35u { return; }\n    let input=seed[id.x];","let ptr=&seed[id.x]; if id.x >= 35u { return; } let input=*ptr;")),
            ("whole-array load",FIRST.replace("let input=seed[id.x];","let all=seed; let input=all[0];")),
            ("whole-array store",FIRST.replace("moved[id.x]=Row(input.pos+vec2f(0.25,0.5),input.color,input.age+1u);","moved=seed;")),
            ("pointer selected",FIRST.replace("let input=seed[id.x];","let ptr=select(&seed[0],&seed[id.x],id.x>0u); let input=*ptr;")),
        ]{
            assert!(lower(&source(&text)).is_err(),"{case} was unexpectedly accepted");
        }
    }
    #[test]
    fn missing_storage_emit_cannot_bypass_guard_proof(){
        let source=source(FIRST);
        let mut module=naga::front::wgsl::parse_str(&source.text).unwrap();
        let info=checked(&module,&source).unwrap();
        let f=&mut module.entry_points[0].function;
        let at=f.body.iter().position(|s|matches!(s,S::Emit(range)
            if range.clone().any(|h|matches!(f.expressions[h],E::Load{..})))).expect("typed load Emit");
        f.body.cull(at..at+1);
        // The pinned validator actually accepts this malformed scheduling
        // mutation. Do not rely on it for the resident dominance invariant.
        let fresh=checked(&module,&source).expect("pinned Naga accepts removed storage Emit");
        assert!(prove(&module,&fresh,&source).is_err(),"missing storage Emit cannot establish proof with fresh type info");
        assert!(prove(&module,&info,&source).is_err(),"missing storage Emit cannot establish proof even with stale type info");
    }
    #[test]
    fn padded_vector3_and_explicit_member_alignment(){
        let direct=r#"
@group(0) @binding(0) var<storage,read> src:array<vec3f,35>;
@group(0) @binding(1) var<storage,read_write> dst:array<vec3f,35>;
@compute @workgroup_size(7) fn advance(@builtin(global_invocation_id) id:vec3u) {
    if id.x >= 35u { return; }
    dst[id.x]=src[id.x]+vec3f(1.0,2.0,3.0);
}
"#;
        let v=lower(&source(direct)).unwrap().reflection;
        assert_eq!((v.slots[0].stride,v.slots[0].bytes),(16,560));
        let padded=r#"
struct Padded { value:vec3f, @align(16) age:u32, }
@group(0) @binding(0) var<storage,read> src:array<Padded,35>;
@group(0) @binding(1) var<storage,read_write> dst:array<Padded,35>;
@compute @workgroup_size(7) fn advance(@builtin(global_invocation_id) id:vec3u) {
    if id.x >= 35u { return; }
    let input=src[id.x];
    dst[id.x].value=input.value+vec3f(1.0,2.0,3.0);
    dst[id.x].age=input.age+1u;
}
"#;
        let p=lower(&source(padded)).unwrap();
        assert_eq!((p.reflection.slots[0].stride,p.reflection.slots[0].bytes),(32,1120));
        assert_ne!(p.reflection.slots[0].layout,v.slots[0].layout);
        let source=source(padded);
        assert_eq!(p.compile(&source).unwrap().words[0],0x07230203);
    }
    #[test]
    fn constant_read_and_exact_layout_change(){
        // An immutable alias formed after the guard is allowed only when
        // Naga resolves it to the same exact storage access-chain pointer.
        let alias=FIRST.replace("let input=seed[id.x];","let ptr=&seed[id.x]; let input=*ptr;");
        assert!(lower(&source(&alias)).is_ok());
        let read=FIRST.replace("seed:array<Row,35>","seed:array<Row,1>").replace("seed[id.x]","seed[0]");
        let r=lower(&source(&read)).unwrap().reflection;
        assert_eq!(r.slots[0].bytes,48);
        let changed=FIRST.replace("age:u32,","age:u32, extra:vec4f,").replace("input.age+1u);","input.age+1u,vec4f(0.0));");
        let r2=lower(&source(&changed)).unwrap().reflection;
        assert_eq!(r2.slots[0].stride,64);
        assert_ne!(r2.slots[0].layout,r.slots[1].layout);
    }
    #[test]
    fn old_map_classification_and_raw_spirv_unchanged_kind(){
        let map=source("@compute @workgroup_size(7) fn transform(value:u32,index:u32)->u32 { let a=value*3u+index; return a^(a>>16u); }");
        let c=super::super::compute::compile(&map).unwrap().unwrap();
        assert!(c.resident.is_none()&&c.words[0]==0x07230203);
        assert!(c.hue.contains("pub fn compute_spirv()")&&c.hue.contains("pub fn run_cpu("));
    }
}
