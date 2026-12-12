use std::io::{self, Read};
use std::time::Instant;

fn sample(data: &[u8], frame: usize) -> Option<u32> {
    let count = usize::from(*data.first()?);
    let block = frame / 8;
    let minimum = 1 + count * 3;
    if frame >= 2040 || block >= count || data.len() < minimum {
        return None;
    }
    let offset = 1 + block * 3;
    let start = usize::from(u16::from_le_bytes([data[offset], data[offset + 1]]));
    let width = usize::from(data[offset + 2]);
    if width > 12 || start < minimum || start + width > data.len() {
        return None;
    }
    if width == 0 {
        return Some(0);
    }
    let bit = frame % 8 * width;
    let shift = bit % 8;
    let count = (shift + width).div_ceil(8);
    let mut value = 0;
    for i in 0..count {
        value |= u32::from(data[start + bit / 8 + i]) << (i * 8);
    }
    Some((value >> shift) & ((1 << width) - 1))
}

#[cfg(windows)]
fn peak_kib() -> usize {
    use std::ffi::c_void;
    #[repr(C)]
    struct Memory {
        size: u32,
        faults: u32,
        counters: [usize; 8],
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn K32GetProcessMemoryInfo(process: *mut c_void, counters: *mut Memory, bytes: u32) -> i32;
    }
    let size = std::mem::size_of::<Memory>() as u32;
    let mut result = Memory {
        size,
        faults: 0,
        counters: [0; 8],
    };
    if unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut result, size) } == 0 {
        0
    } else {
        result.counters[0] / 1024
    }
}

#[cfg(not(windows))]
fn peak_kib() -> usize {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            status.lines().find_map(|line| {
                line.strip_prefix("VmHWM:")?
                    .split_whitespace()
                    .next()?
                    .parse()
                    .ok()
            })
        })
        .unwrap_or(0)
}

fn main() -> io::Result<()> {
    let mut data = [0; 4096];
    let start = Instant::now();
    let path = if cfg!(bench_deflate) {
        "track.deflate"
    } else {
        "track.bin"
    };
    let mut file = std::fs::File::open(path)?;
    let mut len = 0;
    loop {
        if len == data.len() {
            return Err(io::Error::other("fixture exceeds the benchmark capacity"));
        }
        let count = file.read(&mut data[len..])?;
        len += count;
        if count == 0 {
            break;
        }
    }
    drop(file);
    let loaded = Instant::now();
    #[cfg(bench_deflate)]
    let mut output = [0; 4096];
    #[cfg(bench_deflate)]
    let (data, decoded) = {
        unsafe extern "C" {
            fn hue_std_deflate_decode(
                input: *const u8,
                len: u64,
                output: *mut u8,
                capacity: u64,
                limit: u64,
            ) -> u64;
        }
        let written = unsafe {
            hue_std_deflate_decode(data.as_ptr(), len as u64, output.as_mut_ptr(), 4096, 4096)
        };
        if written > 4096 {
            return Err(io::Error::other("could not decode the fixture"));
        }
        (&output[..written as usize], Instant::now())
    };
    #[cfg(not(bench_deflate))]
    let (data, decoded) = (&data[..len], loaded);
    let checksum: u64 = (0..32)
        .map(|q| u64::from(sample(data, q * 3571 % 2040).unwrap_or(0)))
        .sum();
    let end = Instant::now();
    #[cfg(bench_deflate)]
    let allocations = unsafe {
        unsafe extern "C" {
            fn hue_bench_codec_allocations() -> u64;
        }
        hue_bench_codec_allocations() as i64
    };
    #[cfg(not(bench_deflate))]
    let allocations = -1;
    println!(
        "{} {} {} {checksum} {} {allocations}",
        (loaded - start).as_nanos(),
        (decoded - loaded).as_nanos(),
        (end - decoded).as_nanos(),
        peak_kib(),
    );
    Ok(())
}
