//! Сколько памяти занято: физическая, выделенная (с файлом подкачки), системный кэш, сама подкачка.

/// Всё в байтах.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Status { pub total: u64, pub avail: u64, pub load_pct: u8, pub commit: u64, pub commit_limit: u64, pub cache: u64, pub swap: u64, pub swap_total: u64 }

impl Status {
    pub fn used(&self) -> u64 { self.total.saturating_sub(self.avail) }
}

pub fn status() -> Status {
    use windows_sys::Win32::System::ProcessStatus::{K32GetPerformanceInfo, PERFORMANCE_INFORMATION};
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: обе структуры — простые C-структуры с заполненным размером
    unsafe {
        let mut m: MEMORYSTATUSEX = std::mem::zeroed();
        m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        GlobalMemoryStatusEx(&mut m);
        let mut p: PERFORMANCE_INFORMATION = std::mem::zeroed();
        p.cb = size_of::<PERFORMANCE_INFORMATION>() as u32;
        K32GetPerformanceInfo(&mut p, p.cb);
        let page = p.PageSize as u64;
        let (swap, swap_total) = pagefiles(page);
        Status {
            swap, swap_total,
            total: m.ullTotalPhys, avail: m.ullAvailPhys, load_pct: m.dwMemoryLoad.min(100) as u8,
            commit: p.CommitTotal as u64 * page, commit_limit: p.CommitLimit as u64 * page, cache: p.SystemCache as u64 * page,
        }
    }
}

/// Файлы подкачки, всё вместе: (занято, размер) в байтах. Из Win32 этого не узнать — только
/// `NtQuerySystemInformation(SystemPageFileInformation)`; подкачки нет или вызов не удался — (0, 0).
fn pagefiles(page: u64) -> (u64, u64) {
    use std::ffi::c_void;
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    type F = unsafe extern "system" fn(u32, *mut c_void, u32, *mut u32) -> i32;
    const SYSTEM_PAGEFILE_INFORMATION: u32 = 18;
    static FN: std::sync::OnceLock<Option<F>> = std::sync::OnceLock::new();
    // SAFETY: ntdll загружена в каждый процесс; сигнатура — из winternl.h
    let Some(f) = *FN.get_or_init(|| unsafe {
        GetProcAddress(GetModuleHandleW(crate::winsys::wide("ntdll.dll").as_ptr()), c"NtQuerySystemInformation".as_ptr().cast())
            .map(|p| std::mem::transmute::<unsafe extern "system" fn() -> isize, F>(p))
    }) else { return (0, 0) };
    // записи: NextEntryOffset, TotalSize, TotalInUse, PeakUsage (u32, в страницах), дальше имя; 64 КБ хватит на любые
    let mut buf = vec![0u64; 8192];
    let len = (buf.len() * 8) as u32;
    let mut got = 0u32;
    // SAFETY: буфер выровнен и нужного размера
    if unsafe { f(SYSTEM_PAGEFILE_INFORMATION, buf.as_mut_ptr().cast(), len, &mut got) } < 0 { return (0, 0); }
    let bytes: &[u8] = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast(), len as usize) };
    let u32_at = |o: usize| u32::from_le_bytes(bytes[o..o + 4].try_into().unwrap()) as u64;
    let (mut used, mut total, mut off) = (0, 0, 0usize);
    while got > 0 && off + 16 <= bytes.len() {
        total += u32_at(off + 4) * page;
        used += u32_at(off + 8) * page;
        match u32_at(off) as usize { 0 => break, next => off += next }
    }
    (used, total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_is_sane() {
        let s = status();
        assert!(s.total > 0 && s.avail <= s.total && s.load_pct <= 100, "{s:?}");
        assert!(s.commit > 0 && s.commit <= s.commit_limit && s.cache > 0, "{s:?}");
        assert!(s.swap <= s.swap_total, "{s:?}");
    }
}
