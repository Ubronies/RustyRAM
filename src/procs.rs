//! Процессы текущего пользователя в его сессии и сколько памяти они держат.

#[derive(Debug, Clone, PartialEq)]
pub struct Proc { pub pid: u32, pub name: String, pub private: u64, pub ws: u64 }

/// Свои процессы (тот же пользователь, та же сессия).
pub fn own() -> Vec<Proc> {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
    use windows_sys::Win32::System::Threading::{PROCESS_NAME_WIN32, QueryFullProcessImageNameW};
    let mut v = vec![];
    crate::clean::for_own_processes(|h, pid| {
        // SAFETY: h открыт с QUERY_LIMITED_INFORMATION; буферы с размерами
        unsafe {
            let mut c: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
            c.cb = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
            if K32GetProcessMemoryInfo(h, (&mut c as *mut PROCESS_MEMORY_COUNTERS_EX).cast::<PROCESS_MEMORY_COUNTERS>(), c.cb) == 0 { return; }
            let mut buf = [0u16; 1024];
            let mut n = buf.len() as u32;
            if QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut n) == 0 { return; }
            let path = String::from_utf16_lossy(&buf[..n as usize]);
            let name = path.rsplit('\\').next().unwrap_or(&path).to_string();
            v.push(Proc { pid, name, private: c.PrivateUsage as u64, ws: c.WorkingSetSize as u64 });
        }
    });
    v
}

/// Первые `n` по закрытой памяти, по убыванию.
pub fn top(v: &[Proc], n: usize) -> Vec<Proc> {
    let mut v = v.to_vec();
    v.sort_by_key(|p| std::cmp::Reverse(p.private));
    v.truncate(n);
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(pid: u32, private: u64) -> Proc { Proc { pid, name: format!("p{pid}.exe"), private, ws: 0 } }

    #[test]
    fn top_sorts_by_private() {
        let v = [p(1, 10), p(2, 30), p(3, 20)];
        assert_eq!(top(&v, 2).iter().map(|p| p.pid).collect::<Vec<_>>(), [2, 3]);
        assert_eq!(top(&v, 10).len(), 3);
    }

    #[test]
    fn own_lists_this_process() {
        let me = std::process::id();
        let v = own();
        let mine = v.iter().find(|p| p.pid == me).expect("себя видно");
        assert!(mine.name.to_ascii_lowercase().ends_with(".exe") && !mine.name.contains('\\'));
        assert!(mine.private > 0 && mine.ws > 0);
    }
}
