#![no_std]
use core::panic::PanicInfo;
#[panic_handler] fn panic(_: &PanicInfo<'_>)->!{loop{}}
const N:usize=8192;
#[repr(C)]#[derive(Clone,Copy)]
struct Clip{x:f32,y:f32,z:f32,w:f32}
#[repr(C)]#[derive(Clone,Copy)]
struct Ndc{x:f32,y:f32,z:f32}
#[repr(C)]
pub struct Frame{clip:[Clip;N],out:[Ndc;N]}
#[no_mangle]
pub extern "C" fn hue_project(frame:*mut Frame,count:usize){
    if count>N{return;}
    // C caller supplies the live, initialized, uniquely writable Frame.
    let f=unsafe{&mut *frame};
    for (v,p) in f.clip[..count].iter().zip(&mut f.out[..count]){
        *p=Ndc{x:v.x/v.w,y:v.y/v.w,z:v.z/v.w};
    }
}
