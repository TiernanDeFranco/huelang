#![no_std]

#[repr(C)]
pub struct Checked {
    present: bool,
    payload: u32,
}

#[repr(C)]
struct Slice {
    data: *const u32,
    len: usize,
}

#[inline(never)]
extern "C" fn checksum(p: Slice, i: Slice) -> u32 {
    // Each caller supplies two initialized arrays of exactly four values.
    unsafe {
        (p.data.read() >> 1)
            ^ (p.data.add(1).read() << 3)
            ^ (p.data.add(2).read() >> 5)
            ^ (p.data.add(3).read() << 7)
            ^ (i.data.read() << 2)
            ^ (i.data.add(1).read() >> 3)
            ^ (i.data.add(2).read() >> 11)
            ^ (i.data.add(3).read() << 4)
    }
}

#[cfg(storage = "heap")]
unsafe extern "C" {
    fn realloc(old: *mut core::ffi::c_void, bytes: usize) -> *mut core::ffi::c_void;
    fn free(data: *mut core::ffi::c_void);
}

#[cfg(not(storage = "fixed"))]
#[repr(C)]
struct Buffer {
    data: *mut u32,
    len: usize,
    #[cfg(storage = "heap")]
    cap: usize,
}

#[cfg(not(storage = "fixed"))]
impl Buffer {
    #[inline(always)]
    fn first(&mut self, item: u32) -> bool {
        #[cfg(storage = "heap")]
        {
            // This is the first append. A null old address requests new storage.
            self.data =
                unsafe { realloc(core::ptr::null_mut(), 4 * core::mem::size_of::<u32>()).cast() };
            if self.data.is_null() {
                return false;
            }
            self.cap = 4;
        }
        self.append(item);
        true
    }

    #[inline(always)]
    fn append(&mut self, item: u32) {
        // The only caller appends four times after acquiring a four-item region.
        unsafe { self.data.add(self.len).write(item) };
        self.len = self.len.wrapping_add(1);
    }

    #[inline(always)]
    fn view(&self) -> Slice {
        Slice {
            data: self.data,
            len: self.len,
        }
    }
}

#[cfg(storage = "heap")]
impl Drop for Buffer {
    fn drop(&mut self) {
        if !self.data.is_null() {
            // This Buffer owns the only allocation returned by its first append.
            unsafe { free(self.data.cast()) };
        }
    }
}

#[inline(never)]
fn step(seed: u32) -> Checked {
    #[cfg(storage = "fixed")]
    let payload = {
        let positions = [
            seed,
            (seed >> 3) ^ 2654435769,
            (seed << 5) ^ (seed >> 7),
            seed ^ 2779096485,
        ];
        let indices = [
            seed ^ 1664525,
            seed >> 2,
            (seed << 3) ^ 1013904223,
            (seed >> 4) ^ 65599,
        ];
        checksum(
            Slice {
                data: positions.as_ptr(),
                len: 4,
            },
            Slice {
                data: indices.as_ptr(),
                len: 4,
            },
        )
    };

    #[cfg(not(storage = "fixed"))]
    let payload = {
        #[cfg(storage = "data")]
        let (mut positions, mut indices) = {
            // The C entry calls this benchmark sequentially. No address escapes step.
            static mut POSITIONS: [u32; 4] = [0; 4];
            static mut INDICES: [u32; 4] = [0; 4];
            (
                Buffer {
                    data: (&raw mut POSITIONS).cast(),
                    len: 0,
                },
                Buffer {
                    data: (&raw mut INDICES).cast(),
                    len: 0,
                },
            )
        };
        #[cfg(storage = "heap")]
        let (mut positions, mut indices) = {
            let empty = || Buffer {
                data: core::ptr::null_mut(),
                len: 0,
                cap: 0,
            };
            (empty(), empty())
        };

        if !positions.first(seed) || !indices.first(seed ^ 1664525) {
            return Checked {
                present: false,
                payload: 0,
            };
        }
        positions.append((seed >> 3) ^ 2654435769);
        indices.append(seed >> 2);
        positions.append((seed << 5) ^ (seed >> 7));
        indices.append((seed << 3) ^ 1013904223);
        positions.append(seed ^ 2779096485);
        indices.append((seed >> 4) ^ 65599);
        checksum(positions.view(), indices.view())
    };

    Checked {
        present: true,
        payload,
    }
}

macro_rules! batch {
    (body $previous:ident, $value:ident) => {{
        let mut index = 0usize;
        while index < 16 {
            let next = $previous($value);
            if !next.present {
                return next;
            }
            $value = next.payload;
            index = index.wrapping_add(1);
        }
        Checked { present: true, payload: $value }
    }};
    ($name:ident, $previous:ident) => {
        #[inline(never)]
        fn $name(mut value: u32) -> Checked {
            batch!(body $previous, value)
        }
    };
}

batch!(batch_0, step);
batch!(batch_1, batch_0);
batch!(batch_2, batch_1);
batch!(batch_3, batch_2);

#[unsafe(no_mangle)]
/// # Safety
/// For data-stack storage, calls must run sequentially and cannot reenter.
pub unsafe extern "C" fn data_stack_run(mut value: u32) -> Checked {
    batch!(body batch_3, value)
}
