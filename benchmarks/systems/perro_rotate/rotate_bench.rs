#![no_std]
use core::panic::PanicInfo;
#[panic_handler] fn panic(_: &PanicInfo<'_>)->!{loop{}}
const N:usize=8192;
#[repr(C)]#[derive(Clone,Copy)]
struct Vec3{x:f32,y:f32,z:f32}
#[repr(C)]#[derive(Clone,Copy)]
struct Quat{x:f32,y:f32,z:f32,w:f32}
#[repr(C)]#[derive(Clone,Copy)]
struct Parent{position:Vec3,scale:Vec3,rotation:Quat}
#[repr(C)]
pub struct Frame{parent:Parent,local:[Vec3;N],world:[Vec3;N]}
#[no_mangle]
pub extern "C" fn hue_rotate(frame:*mut Frame,count:usize){
    if count>N{return;}
    // FFI caller supplies a live, initialized, uniquely writable Frame.
    let f=unsafe{&mut *frame};
    let p=f.parent;let q=p.rotation;
    let b2=(q.x*q.x+q.y*q.y)+q.z*q.z;
    let ww=q.w*q.w-b2;let tw=q.w*2.0;
    for (v,out) in f.local[..count].iter().zip(f.world[..count].iter_mut()){
        let x=p.scale.x*v.x;let y=p.scale.y*v.y;let z=p.scale.z*v.z;
        let d=((x*q.x+y*q.y)+z*q.z)*2.0;
        let rx=(x*ww+q.x*d)+(q.y*z-q.z*y)*tw;
        let ry=(y*ww+q.y*d)+(q.z*x-q.x*z)*tw;
        let rz=(z*ww+q.z*d)+(q.x*y-q.y*x)*tw;
        *out=Vec3{x:p.position.x+rx,y:p.position.y+ry,z:p.position.z+rz};
    }
}
