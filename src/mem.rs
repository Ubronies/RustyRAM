//! Сколько памяти занято: физическая, выделенная (с файлом подкачки), системный кэш.

/// Всё в байтах.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Status { pub total: u64, pub avail: u64, pub load_pct: u8, pub commit: u64, pub commit_limit: u64, pub cache: u64 }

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
        Status {
            total: m.ullTotalPhys, avail: m.ullAvailPhys, load_pct: m.dwMemoryLoad.min(100) as u8,
            commit: p.CommitTotal as u64 * page, commit_limit: p.CommitLimit as u64 * page, cache: p.SystemCache as u64 * page,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_is_sane() {
        let s = status();
        assert!(s.total > 0 && s.avail <= s.total && s.load_pct <= 100, "{s:?}");
        assert!(s.commit > 0 && s.commit <= s.commit_limit && s.cache > 0, "{s:?}");
    }
}
