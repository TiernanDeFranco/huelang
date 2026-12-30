#![no_std]
extern "C" {fn abort()->!;}
#[panic_handler]
fn panic(_: &core::panic::PanicInfo)->!{unsafe{abort()}}
#[no_mangle]
pub extern "C" fn rust_eh_personality()->!{unsafe{abort()}}
const CAP:usize=8192;const SLOTS:usize=16384;const MISS:i32=i32::MIN;
#[repr(C)]
#[derive(Clone,Copy)]
struct Key{slot:usize,generation:u32}
#[repr(C)]
pub struct Store{len:usize,rows:[usize;SLOTS],keys:[Key;CAP],values:[i32;CAP]}
#[inline(always)]
fn find(s:&Store,slot:usize,generation:u32)->usize{
    if s.len>CAP||slot>=SLOTS{return CAP;}
    let row=s.rows[slot];if row>=s.len{return CAP;}
    let k=s.keys[row];if k.slot!=slot||k.generation!=generation{return CAP;} row
}
#[no_mangle]
pub unsafe extern "C" fn hue_find(p:*mut Store,slot:usize,generation:u32)->usize{find(unsafe{&*p},slot,generation)}
#[no_mangle]
pub unsafe extern "C" fn hue_insert(p:*mut Store,slot:usize,generation:u32,value:i32)->i32{
    let s=unsafe{&mut *p};if slot>=SLOTS||s.len>=CAP{return 0;}
    let row=s.len;if s.rows[slot]<row{return 0;}
    s.keys[row]=Key{slot,generation};s.values[row]=value;s.rows[slot]=row;s.len=row+1;1
}
#[no_mangle]
pub unsafe extern "C" fn hue_remove(p:*mut Store,slot:usize,generation:u32)->i32{
    let s=unsafe{&mut *p};let row=find(s,slot,generation);if row==CAP{return MISS;}
    let last=s.len-1;let removed=s.values[row];
    if row<last{let moved=s.keys[last];if moved.slot>=SLOTS||moved.slot==slot||s.rows[moved.slot]!=last{return MISS;}
        s.keys[row]=moved;s.values[row]=s.values[last];s.rows[moved.slot]=row;
    }s.rows[slot]=CAP;s.len=last;removed
}
