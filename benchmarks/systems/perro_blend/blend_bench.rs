#![no_std]
use core::panic::PanicInfo;
#[panic_handler] fn panic(_: &PanicInfo<'_>)->!{loop{}}
const N:usize=8192;
#[repr(C)]#[derive(Clone,Copy)]
struct Vec3{x:f32,y:f32,z:f32}
#[repr(C)]
pub struct Frame{t:f32,first:[Vec3;N],second:[Vec3;N],out:[Vec3;N]}
#[no_mangle]
pub extern "C" fn hue_blend(frame:*mut Frame,count:usize){
    if count>N{return;}
    // Caller supplies a live, initialized, uniquely writable Frame.
    let f=unsafe{&mut *frame};
    let t=f.t;
    for ((a,b),out) in f.first[..count].iter().zip(&f.second[..count]).zip(&mut f.out[..count]){
        *out=Vec3{x:a.x+(b.x-a.x)*t,y:a.y+(b.y-a.y)*t,z:a.z+(b.z-a.z)*t};
    }
}
