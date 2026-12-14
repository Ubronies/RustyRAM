//! Процессы текущего пользователя в его сессии и сколько памяти они держат.

#[derive(Debug, Clone, PartialEq)]
/// `private` — всего выделено программе (её собственная память), `ws` — сколько из этого сейчас в ОЗУ.
pub struct Proc { pub pid: u32, pub name: String, pub private: u64, pub ws: u64, /** полный путь к exe — для значка */ pub path: String }

impl Proc {
    /// Выделено, но не в ОЗУ: выгружено в подкачку (или ещё ни разу не тронуто — отличить нельзя).
    pub fn swapped(&self) -> u64 { self.private.saturating_sub(self.ws) }
}

/// Свои процессы (тот же пользователь, та же сессия).
pub fn own() -> Vec<Proc> {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX2};
    use windows_sys::Win32::System::Threading::{PROCESS_NAME_WIN32, QueryFullProcessImageNameW};
    let mut v = vec![];
    crate::clean::for_own_processes(|h, pid| {
        // SAFETY: h открыт с QUERY_LIMITED_INFORMATION; буферы с размерами
        unsafe {
            // EX2 (частный рабочий набор, как «Память» в диспетчере задач) — с Windows 10 21H2; старше — EX, без него
            let mut c: PROCESS_MEMORY_COUNTERS_EX2 = std::mem::zeroed();
            let p = (&mut c as *mut PROCESS_MEMORY_COUNTERS_EX2).cast::<PROCESS_MEMORY_COUNTERS>();
            let ex = size_of::<windows_sys::Win32::System::ProcessStatus::PROCESS_MEMORY_COUNTERS_EX>() as u32;
            if K32GetProcessMemoryInfo(h, p, size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32) == 0 {
                c.PrivateWorkingSetSize = 0;
                if K32GetProcessMemoryInfo(h, p, ex) == 0 { return; }
            }
            let mut buf = [0u16; 1024];
            let mut n = buf.len() as u32;
            if QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut n) == 0 { return; }
            let path = String::from_utf16_lossy(&buf[..n as usize]);
            let name = path.rsplit('\\').next().unwrap_or(&path).to_string();
            let ws = if c.PrivateWorkingSetSize > 0 { c.PrivateWorkingSetSize } else { c.WorkingSetSize.min(c.PrivateUsage) };
            v.push(Proc { pid, name, private: c.PrivateUsage as u64, ws: ws as u64, path });
        }
    });
    v
}

/// Первые `n` по всей своей памяти (в ОЗУ + в подкачке), по убыванию.
pub fn top(v: &[Proc], n: usize) -> Vec<Proc> {
    let mut v = v.to_vec();
    v.sort_by_key(|p| std::cmp::Reverse(p.private));
    v.truncate(n);
    v
}

/// Программа целиком: все процессы одного exe (у браузера их десятки).
#[derive(Debug, Clone, PartialEq)]
pub struct Group { pub key: String, pub name: String, pub path: String, pub procs: Vec<Proc>, pub private: u64, pub ws: u64 }

impl Group {
    pub fn swapped(&self) -> u64 { self.private.saturating_sub(self.ws) }
    pub fn pids(&self) -> Vec<u32> { self.procs.iter().map(|p| p.pid).collect() }
}

/// Сложить процессы по имени exe (без учёта регистра); внутри — от больших к меньшим.
pub fn groups(v: &[Proc]) -> Vec<Group> {
    let mut map: std::collections::BTreeMap<String, Group> = Default::default();
    for p in v {
        let key = p.name.to_lowercase();
        let g = map.entry(key.clone()).or_insert_with(|| Group { key, name: p.name.clone(), path: p.path.clone(), procs: vec![], private: 0, ws: 0 });
        g.private += p.private;
        g.ws += p.ws;
        g.procs.push(p.clone());
    }
    let mut out: Vec<Group> = map.into_values().collect();
    for g in &mut out { g.procs.sort_by_key(|p| std::cmp::Reverse(p.private)); }
    out
}

/// Известные браузеры — для фильтра «Браузеры».
pub fn is_browser(key: &str) -> bool {
    const B: &[&str] = &["chrome.exe", "msedge.exe", "firefox.exe", "opera.exe", "opera_gx.exe", "brave.exe", "vivaldi.exe",
        "browser.exe", "arc.exe", "librewolf.exe", "waterfox.exe", "floorp.exe", "thorium.exe", "chromium.exe", "iexplore.exe", "zen.exe"];
    B.contains(&key)
}

/// Чьи окна на экране: (pid со свёрнутыми окнами, pid с открытыми). Только видимые окна верхнего уровня.
pub fn window_pids() -> (std::collections::HashSet<u32>, std::collections::HashSet<u32>) {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindow, GetWindowThreadProcessId, GW_OWNER, IsIconic, IsWindowVisible};
    type Sets = (std::collections::HashSet<u32>, std::collections::HashSet<u32>);
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> i32 {
        // SAFETY: l — указатель на Sets из window_pids, живой до конца EnumWindows
        unsafe {
            if IsWindowVisible(h) == 0 || !GetWindow(h, GW_OWNER).is_null() { return 1; }
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, &mut pid);
            let sets = &mut *(l as *mut Sets);
            if IsIconic(h) != 0 { sets.0.insert(pid); } else { sets.1.insert(pid); }
        }
        1
    }
    let mut sets: Sets = Default::default();
    // SAFETY: колбэк выше, указатель живёт до возврата
    unsafe { EnumWindows(Some(each), &mut sets as *mut Sets as LPARAM) };
    sets
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_by_exe() {
        let mut a = p(1, 10); a.name = "Chrome.exe".into();
        let mut b = p(2, 30); b.name = "chrome.exe".into();
        let c = p(3, 5);
        let g = groups(&[a, b, c]);
        assert_eq!(g.len(), 2);
        let ch = g.iter().find(|g| g.key == "chrome.exe").unwrap();
        assert_eq!((ch.private, ch.pids()), (40, vec![2, 1]), "сумма, внутри — от больших");
        assert!(is_browser("chrome.exe") && !is_browser("code.exe"));
    }

    fn p(pid: u32, private: u64) -> Proc { Proc { pid, name: format!("p{pid}.exe"), private, ws: 0, path: String::new() } }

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
        assert!(mine.ws <= mine.private, "в ОЗУ — только своя (частная) часть, не больше всего: {mine:?}");
    }
}
