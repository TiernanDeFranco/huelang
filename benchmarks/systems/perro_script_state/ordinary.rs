#![no_std]
extern "C" {fn abort()->!;}
#[panic_handler] fn panic(_: &core::panic::PanicInfo)->! {unsafe{abort()}}
#[no_mangle] pub extern "C" fn rust_eh_personality()->!{unsafe{abort()}}
const N:usize=50000;
#[repr(C)] pub struct State{frame:u64,hp:i32,pos:[f32;3]}
#[repr(C)] pub struct Entry{id:u64,tag:u64,state:State}
#[repr(C)] pub struct Table{sparse:[u32;N+1],dense:[Entry;N]}
#[inline(always)] fn find(t:&Table,id:u64,cache:u32)->Option<usize>{let mut i=cache as usize;if t.dense.get(i).map(|e|e.id)!=Some(id){let slot=id as u32 as usize;i=*t.sparse.get(slot)? as usize;if t.dense.get(i).map(|e|e.id)!=Some(id){return None;}}(t.dense.get(i)?.tag==17).then_some(i)}
#[no_mangle] pub unsafe extern "C" fn hue_owner_read(p:*mut State)->u64{unsafe{(&*p).frame}}
#[no_mangle] pub unsafe extern "C" fn hue_owner_mut(p:*mut State)->u64{let s=unsafe{&mut *p};s.frame=s.frame.wrapping_add(1);s.frame}
#[no_mangle] pub unsafe extern "C" fn hue_state_read(p:*mut Table,id:u64,cached:u32)->u64{let t=unsafe{&*p};find(t,id,cached).and_then(|i|t.dense.get(i)).map_or(0,|e|e.state.frame)}
#[no_mangle] pub unsafe extern "C" fn hue_state_mut(p:*mut Table,id:u64,cached:u32)->u64{let t=unsafe{&mut *p};let Some(i)=find(t,id,cached) else{return 0};let Some(e)=t.dense.get_mut(i) else{return 0};e.state.frame=e.state.frame.wrapping_add(1);e.state.frame}
