#![no_std]
extern "C" { fn abort() -> !; }
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! { unsafe { abort() } }
// Matched dense scan. Unsafe FFI only; optional unchecked store justified by
// count <= i < N, exactly the invariant verified in the Hue implementation.
const N: usize = 20000;
#[repr(C)]
pub struct Frame { x: [f32; N], y: [f32; N], hits: [u32; N] }
#[no_mangle]
pub unsafe extern "C" fn hue_query(p: *mut Frame, origin: usize) -> usize {
    let f = unsafe { &mut *p };
    let (ox, oy) = (f.x[origin], f.y[origin]);
    let mut count = 0usize;
    for i in 0..N {
        let dx = f.x[i] - ox;
        let dy = f.y[i] - oy;
        if dx >= -8.0 && dx <= 8.0 && dy >= -8.0 && dy <= 8.0 {
            #[cfg(unsafe_output)]
            unsafe { *f.hits.get_unchecked_mut(count) = i as u32; }
            #[cfg(not(unsafe_output))]
            { f.hits[count] = i as u32; }
            count += 1;
        }
    }
    count
}


// The no_std, panic=abort static library cannot unwind. Some prebuilt core
// object files still reference the platform personality; abort if invoked.
#[no_mangle]
pub extern "C" fn rust_eh_personality() -> ! { unsafe { abort() } }
