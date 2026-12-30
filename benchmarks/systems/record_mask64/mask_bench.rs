#![no_std]
use core::panic::PanicInfo;
#[panic_handler] fn panic(_: &PanicInfo<'_>)->!{loop{}}
const N:usize=8192;
#[repr(C)]#[derive(Clone,Copy)]
struct Words{a:u64,b:u64,c:u64,d:u64}
#[repr(C)]
pub struct Frame{keep:u64,set:u64,toggle:u64,words:[Words;N]}
#[no_mangle]
pub extern "C" fn hue_mask(frame:*mut Frame,count:usize){
    if count>N{return;}
    let f=unsafe{&mut *frame}; // reviewed C caller contract
    let (keep,set,toggle)=(f.keep,f.set,f.toggle);
    for w in &mut f.words[..count]{
        *w=Words{a:((w.a&keep)|set)^toggle,b:((w.b&keep)|set)^toggle,c:((w.c&keep)|set)^toggle,d:((w.d&keep)|set)^toggle};
    }
}
