use std::collections::{BTreeMap, BTreeSet};

fn tree_bytes(root: u32, rows: Vec<(u32, u32, u64)>) -> Option<u64> {
    let mut descendants = BTreeMap::<u32, Vec<u32>>::new();
    let mut reported = BTreeMap::<u32, u64>::new();
    for (pid, parent, rss) in rows {
        descendants.entry(parent).or_default().push(pid);
        reported.insert(pid, rss);
    }
    if !reported.contains_key(&root) {
        return None;
    }
    let mut queue = vec![root];
    let mut seen = BTreeSet::new();
    let mut bytes = 0;
    while let Some(pid) = queue.pop() {
        if !seen.insert(pid) {
            continue;
        }
        bytes += reported.get(&pid).copied().unwrap_or(0);
        if let Some(c) = descendants.get(&pid) {
            queue.extend(c);
        }
    }
    (bytes != 0).then_some(bytes)
}

#[cfg(target_os = "linux")]
pub fn tree(root: u32) -> Option<u64> {
    let rows = std::fs::read_dir("/proc")
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let pid = entry.file_name().to_str()?.parse::<u32>().ok()?;
            let status = std::fs::read_to_string(entry.path().join("status")).ok()?;
            let parent = status
                .lines()
                .find_map(|line| line.strip_prefix("PPid:"))?
                .trim()
                .parse()
                .ok()?;
            let rss = status
                .lines()
                .find_map(|line| line.strip_prefix("VmRSS:"))
                .and_then(|line| line.split_whitespace().next())
                .and_then(|kib| kib.parse::<u64>().ok())
                .unwrap_or(0);
            Some((pid, parent, rss * 1024))
        })
        .collect();
    tree_bytes(root, rows)
}

#[cfg(windows)]
pub fn tree(root: u32) -> Option<u64> {
    use std::ffi::c_void;
    use std::mem::{size_of, zeroed};
    type Handle = *mut c_void;
    #[repr(C)]
    struct ProcessEntry {
        size: u32,
        usage: u32,
        pid: u32,
        heap: usize,
        module: u32,
        threads: u32,
        parent: u32,
        priority: i32,
        flags: u32,
        file: [u16; 260],
    }
    #[repr(C)]
    struct ProcessMemory {
        size: u32,
        faults: u32,
        peak: usize,
        working_set: usize,
        paged_peak: usize,
        paged: usize,
        nonpaged_peak: usize,
        nonpaged: usize,
        pagefile: usize,
        pagefile_peak: usize,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> Handle;
        fn Process32FirstW(snapshot: Handle, entry: *mut ProcessEntry) -> i32;
        fn Process32NextW(snapshot: Handle, entry: *mut ProcessEntry) -> i32;
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
        fn CloseHandle(handle: Handle) -> i32;
        fn K32GetProcessMemoryInfo(handle: Handle, info: *mut ProcessMemory, size: u32) -> i32;
    }
    // SAFETY: C-layout structs match the Win32 declarations; all handles are checked
    // and closed, and each initialized struct is passed with its actual size.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(0x02, 0);
        if snapshot as isize == -1 {
            return None;
        }
        let mut entry: ProcessEntry = zeroed();
        entry.size = size_of::<ProcessEntry>() as u32;
        let mut entries = BTreeMap::<u32, Vec<u32>>::new();
        let mut present = false;
        let mut available = Process32FirstW(snapshot, &mut entry);
        while available != 0 {
            present |= entry.pid == root;
            entries.entry(entry.parent).or_default().push(entry.pid);
            available = Process32NextW(snapshot, &mut entry);
        }
        CloseHandle(snapshot);
        if !present {
            return None;
        }
        let mut queue = vec![root];
        let mut seen = BTreeSet::new();
        let mut bytes = 0;
        while let Some(pid) = queue.pop() {
            if !seen.insert(pid) {
                continue;
            }
            if let Some(children) = entries.get(&pid) {
                queue.extend(children);
            }
            let handle = OpenProcess(0x0400 | 0x0010, 0, pid);
            if handle.is_null() {
                continue;
            }
            let mut memory: ProcessMemory = zeroed();
            memory.size = size_of::<ProcessMemory>() as u32;
            if K32GetProcessMemoryInfo(handle, &mut memory, size_of::<ProcessMemory>() as u32) != 0
            {
                bytes += memory.working_set as u64;
            }
            CloseHandle(handle);
        }
        (bytes != 0).then_some(bytes)
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn tree(_root: u32) -> Option<u64> {
    None
}
