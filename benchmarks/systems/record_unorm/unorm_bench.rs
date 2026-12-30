#![no_std]
use core::panic::PanicInfo;
#[panic_handler] fn panic(_: &PanicInfo<'_>)->!{loop{}}
const N:usize=8192;
#[repr(C)]#[derive(Clone,Copy)]
struct Words{a:u32,b:u32,c:u32,d:u32}
#[repr(C)]
pub struct Frame{words:[Words;N]}
#[no_mangle]
pub extern "C" fn hue_mask(frame:*mut Frame,count:usize){
    if count>N{return;}
    let f=unsafe{&mut *frame}; // reviewed C caller contract
    for w in &mut f.words[..count]{
        *w=Words{a:((w.a>>16)&255)*257+1,b:((w.b>>16)&255)*257+1,c:((w.c>>16)&255)*257+1,d:((w.d>>16)&255)*257+1};
    }
}
