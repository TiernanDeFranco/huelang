#![no_std]
use core::panic::PanicInfo;
#[panic_handler] fn panic(_: &PanicInfo<'_>)->!{loop{}}
const N:usize=8192;
#[repr(C)]#[derive(Clone,Copy)]
struct Vec3{x:f32,y:f32,z:f32}
#[repr(C)]
pub struct Frame{position:[Vec3;N],previous:[Vec3;N]}
#[no_mangle]
pub extern "C" fn hue_history(frame:*mut Frame,count:usize){
    if count>N{return;}
    // Same initialized uniquely writable FFI frame as the C and Hue kernels.
    let f=unsafe{&mut *frame};
    for (position,previous) in f.position[..count].iter_mut().zip(f.previous[..count].iter_mut()){
        let old=*position;
        position.x=old.x+0.125;
        *previous=old;
    }
}
