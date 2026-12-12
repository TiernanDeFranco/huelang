#![no_std]

#[repr(C)]
pub struct Backing {
    items: [i32; 4],
}

/// `backing` points to an initialized, writable array of four elements.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn alias_kernel(backing: *mut Backing, value: i32) -> i32 {
    unsafe {
        let left = (&raw mut (*backing).items).cast::<i32>();
        let right = left.add(1);
        let old = *right;
        *left.add(1) = 10;
        *left = *right;
        *right = value;
        *right.add(2) = old;
        *left.add(1)
    }
}
