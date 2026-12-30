#![no_std]
use core::panic::PanicInfo;
#[panic_handler] fn panic(_: &PanicInfo<'_>)->!{loop{}}
const N:usize=8192;
#[repr(C)]#[derive(Clone,Copy)]
struct Vec3{x:f64,y:f64,z:f64}
#[repr(C)]
pub struct Frame{t:f64,first:[Vec3;N],out:[Vec3;N]}
#[no_mangle]
pub extern "C" fn hue_blend(frame:*mut Frame,count:usize){
    if count>N{return;}
    let f=unsafe{&mut *frame}; // reviewed C caller contract
    let t=f.t;
    for (y,x) in f.first[..count].iter().zip(&mut f.out[..count]){
        *x=Vec3{x:x.x+(y.x-x.x)*t,y:x.y+(y.y-x.y)*t,z:x.z+(y.z-x.z)*t};
    }
}
