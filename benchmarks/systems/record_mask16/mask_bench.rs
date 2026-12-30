#![no_std]
use core::panic::PanicInfo;
#[panic_handler] fn panic(_: &PanicInfo<'_>)->!{loop{}}
const N:usize=8192;
#[repr(C)]#[derive(Clone,Copy)]
struct Words{a:u16,b:u16,c:u16,d:u16}
#[repr(C)]
pub struct Frame{keep:u16,set:u16,toggle:u16,words:[Words;N]}
#[no_mangle]
pub extern "C" fn hue_mask(frame:*mut Frame,count:usize){
    if count>N{return;}
    let f=unsafe{&mut *frame}; // reviewed C caller contract
    let (keep,set,toggle)=(f.keep,f.set,f.toggle);
    for w in &mut f.words[..count]{
        *w=Words{a:((w.a&keep)|set)^toggle,b:((w.b&keep)|set)^toggle,c:((w.c&keep)|set)^toggle,d:((w.d&keep)|set)^toggle};
    }
}
