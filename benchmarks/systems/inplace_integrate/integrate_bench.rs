#![no_std]
use core::panic::PanicInfo;
#[panic_handler] fn panic(_: &PanicInfo<'_>)->!{loop{}}
const N:usize=8192;
#[repr(C)]#[derive(Clone,Copy)]
struct Vec3{x:f32,y:f32,z:f32}
#[repr(C)]
pub struct Frame{dt:f32,velocity:[Vec3;N],position:[Vec3;N]}
#[no_mangle]
pub extern "C" fn hue_integrate(frame:*mut Frame,count:usize){
    if count>N{return;}
    // C caller supplies the live, initialized, uniquely writable Frame.
    let f=unsafe{&mut *frame};
    let dt=f.dt;
    for (v,p) in f.velocity[..count].iter().zip(&mut f.position[..count]){
        *p=Vec3{x:p.x+v.x*dt,y:p.y+v.y*dt,z:p.z+v.z*dt};
    }
}
