#![no_std]
use core::panic::PanicInfo;
#[panic_handler] fn panic(_: &PanicInfo<'_>)->!{loop{}}
const N:usize=8192;
#[repr(C)]#[derive(Clone,Copy)]
struct Words{a:u32,b:u32,c:u32,d:u32}
#[repr(C)]
pub struct Frame{keep:u32,set:u32,toggle:u32,words:[Words;N]}
#[no_mangle]
pub extern "C" fn hue_mask(frame:*mut Frame,count:usize){
    if count>N{return;}
    let f=unsafe{&mut *frame}; // reviewed C caller contract
    let (keep,set,toggle)=(f.keep,f.set,f.toggle);
    for w in &mut f.words[..count]{
        *w=Words{a:((w.a&keep)|set)^toggle,b:((w.b&keep)|set)^toggle,c:((w.c&keep)|set)^toggle,d:((w.d&keep)|set)^toggle};
    }
}
