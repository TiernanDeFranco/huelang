#![no_std]
extern "C" { fn abort() -> !; }
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! { unsafe { abort() } }
#[no_mangle]
pub extern "C" fn rust_eh_personality() -> ! { unsafe { abort() } }
const CAP:usize=8192;
#[repr(C)]
#[derive(Clone,Copy)]
struct Vec3{x:f32,y:f32,z:f32}
#[repr(C)]
pub struct Frame{translations:[Vec3;CAP],world:[Vec3;CAP]}
#[no_mangle]
pub unsafe extern "C" fn hue_chain(p:*mut Frame,count:usize){
    let f=unsafe{&mut *p};
    if count==0{return;}
    let src=&f.translations[..count];let dst=&mut f.world[..count];
    let mut sum=src[0];dst[0]=sum;
    for (v,out) in src[1..].iter().zip(dst[1..].iter_mut()){
        sum=Vec3{x:sum.x+v.x,y:sum.y+v.y,z:sum.z+v.z}; *out=sum;
    }
}
