//! How much memory Link uses, next to what the computer has. All in MB.
use std::collections::HashSet;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX, PROCESS_MEMORY_COUNTERS_EX2};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

#[derive(Clone, Copy, Debug, Default)]
pub struct Ram { pub used: u64, pub total: u64, pub free: u64, pub processes: usize }

/// Bytes in memory that nobody else uses (what Task Manager shows), with shared code, and what the program asked for in all.
pub struct Memory { pub own: u64, pub all: u64, pub size: u64 }
pub fn memory(p: HANDLE) -> Option<Memory> {
    unsafe {
        let mut c = PROCESS_MEMORY_COUNTERS_EX2::default();
        if GetProcessMemoryInfo(p, (&raw mut c).cast::<PROCESS_MEMORY_COUNTERS>(), size_of_val(&c) as u32).is_ok() { return Some(Memory { own: c.PrivateWorkingSetSize as u64, all: c.WorkingSetSize as u64, size: c.PrivateUsage as u64 }); }
        // Older versions of Windows don't tell the first one apart.
        let mut c = PROCESS_MEMORY_COUNTERS_EX::default();
        GetProcessMemoryInfo(p, (&raw mut c).cast::<PROCESS_MEMORY_COUNTERS>(), size_of_val(&c) as u32).ok()?;
        Some(Memory { own: c.PrivateUsage.min(c.WorkingSetSize) as u64, all: c.WorkingSetSize as u64, size: c.PrivateUsage as u64 })
    }
}

/// Link and its web engine, counting what each program keeps to itself.
pub fn status() -> Ram {
    let mut ram = Ram::default();
    unsafe {
        let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        if GlobalMemoryStatusEx(&mut m).is_ok() { ram.total = m.ullTotalPhys >> 20; ram.free = m.ullAvailPhys >> 20; }
        for pid in family() {
            let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { continue };
            if let Some(m) = memory(p) { ram.used += m.own; ram.processes += 1; }
            let _ = CloseHandle(p);
        }
    }
    ram.used >>= 20;
    ram
}

/// How much memory Windows can still hand out, counting what it would keep on the disk. In MB.
pub fn left() -> u64 {
    let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    if unsafe { GlobalMemoryStatusEx(&mut m) }.is_ok() { m.ullAvailPageFile >> 20 } else { 0 }
}

/// Link's own programs. Not others you started from it, such as a file you opened.
pub fn family() -> HashSet<u32> {
    let me = std::process::id();
    let mut all = vec![];
    unsafe {
        if let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) {
            let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
            let mut more = Process32FirstW(snap, &mut e).is_ok();
            while more {
                let name = String::from_utf16_lossy(&e.szExeFile[..e.szExeFile.iter().position(|c| *c == 0).unwrap_or(0)]).to_ascii_lowercase();
                if ["msedgewebview2.exe", "yt-dlp.exe"].contains(&name.as_str()) { all.push((e.th32ProcessID, e.th32ParentProcessID)); }
                more = Process32NextW(snap, &mut e).is_ok();
            }
            let _ = CloseHandle(snap);
        }
    }
    let mut family = HashSet::from([me]);
    loop {
        let before = family.len();
        for (pid, parent) in &all { if family.contains(parent) { family.insert(*pid); } }
        if family.len() == before { return family; }
    }
}

/// "A lot": over a fifth of the memory (at least 1.5 GB, at most 4), or over 1 GB while the computer runs out.
pub fn is_a_lot(r: Ram) -> bool { r.used > (r.total / 5).clamp(1500, 4000) || (r.used > 1000 && r.free < r.total / 10) }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_lot_depends_on_the_computer() {
        let r = |used, total, free| is_a_lot(Ram { used, total, free, processes: 1 });
        assert!(!r(900, 8000, 3000) && r(1700, 8000, 3000) && !r(3000, 16000, 5000) && r(3300, 16000, 5000) && !r(3900, 64000, 30000) && r(4100, 64000, 30000) && r(1100, 16000, 1000) && !r(900, 16000, 500));
        let now = status();
        assert!(now.used > 0 && now.total > 1000 && now.free > 0);
    }
}
