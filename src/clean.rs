//! Очистка памяти. Свои процессы — без прав; системные области — только от админа/SYSTEM
//! (`NtSetSystemInformation` с привилегиями SeProfileSingleProcess и SeIncreaseQuota).
use crate::settings::Areas;

#[derive(Debug, Default, PartialEq)]
pub struct Report {
    /// насколько выросла свободная память, байты
    pub freed: u64,
    /// области, которые не удалось очистить, по-русски
    pub failed: Vec<&'static str>,
}

use crate::winsys::wide;
use std::ffi::c_void;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::Security::*;
use windows_sys::Win32::System::ProcessStatus::{K32EmptyWorkingSet, K32EnumProcesses};
use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows_sys::Win32::System::Threading::*;

/// Поджать рабочие наборы процессов текущего пользователя в текущей сессии (и себя), кроме белого списка.
pub fn own_processes(exclude: &[String]) -> Report {
    let before = crate::mem::status().avail;
    trim_own(exclude);
    Report { freed: crate::mem::status().avail.saturating_sub(before), failed: vec![] }
}

fn trim_own(exclude: &[String]) {
    // SAFETY: h открыт с PROCESS_SET_QUOTA
    for_own_processes(|h, _| if !excluded(h, exclude) { unsafe { K32EmptyWorkingSet(h); } });
}

/// Имя exe процесса строчными буквами («chrome.exe»); h — с QUERY_LIMITED_INFORMATION.
pub(crate) fn image_name(h: HANDLE) -> Option<String> {
    let mut buf = [0u16; 1024];
    let mut n = buf.len() as u32;
    // SAFETY: буфер с размером
    if unsafe { QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut n) } == 0 { return None; }
    let path = String::from_utf16_lossy(&buf[..n as usize]);
    Some(path.rsplit('\\').next().unwrap_or(&path).to_lowercase())
}

/// Процесс в белом списке (список уже строчными).
fn excluded(h: HANDLE, exclude: &[String]) -> bool {
    !exclude.is_empty() && image_name(h).is_some_and(|n| exclude.contains(&n))
}

/// Все процессы компьютера, кроме белого списка (служба: «Все программы» при непустом списке).
fn trim_all_except(exclude: &[String]) -> bool {
    // SAFETY: буфер pid с размером, хэндлы закрываем
    unsafe {
        let mut pids = vec![0u32; 8192];
        let mut bytes = 0u32;
        if K32EnumProcesses(pids.as_mut_ptr(), (pids.len() * 4) as u32, &mut bytes) == 0 { return false; }
        for &pid in &pids[..bytes as usize / 4] {
            if pid == 0 { continue; }
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_QUOTA, 0, pid);
            if h.is_null() { continue; }
            if !excluded(h, exclude) { K32EmptyWorkingSet(h); }
            CloseHandle(h);
        }
    }
    true
}

/// Поджать один процесс (кнопка «Поджать» у строки): сколько байт ушло из его рабочего набора; None — нет доступа.
pub fn trim_pid(pid: u32) -> Option<u64> {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    // SAFETY: хэндл закрываем; структура с размером
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_QUOTA, 0, pid);
        if h.is_null() { return None; }
        let ws = || {
            let mut c: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
            c.cb = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
            (K32GetProcessMemoryInfo(h, &mut c, c.cb) != 0).then_some(c.WorkingSetSize as u64)
        };
        let before = ws();
        let ok = K32EmptyWorkingSet(h) != 0;
        let after = ws();
        CloseHandle(h);
        ok.then(|| before.zip(after).map_or(0, |(b, a)| b.saturating_sub(a)))
    }
}

/// Системная очистка по галочкам, белый список не трогаем. Без привилегий каждая область попадает в `failed`.
pub fn system(areas: Areas, exclude: &[String]) -> Report {
    let before = crate::mem::status().avail;
    enable_privilege("SeProfileSingleProcessPrivilege");
    enable_privilege("SeIncreaseQuotaPrivilege");
    let mut failed = vec![];
    let mut run = |on: bool, name: &'static str, ok: &dyn Fn() -> bool| if on && !ok() { failed.push(name) };
    if areas.own_ws && !areas.all_ws { trim_own(exclude); }
    // одной командой ядра — быстрее, но без исключений; есть белый список — по одному процессу
    run(areas.all_ws, "Рабочие наборы всех процессов", &|| if exclude.is_empty() { memory_list(2) } else { trim_all_except(exclude) });
    run(areas.file_cache, "Системный кэш файлов", &|| {
        let mut c = FileCacheInfo { min_ws: usize::MAX, max_ws: usize::MAX, ..Default::default() };
        nt_set(SYSTEM_FILE_CACHE_INFORMATION_EX, (&mut c as *mut FileCacheInfo).cast(), size_of::<FileCacheInfo>() as u32)
    });
    run(areas.standby_low, "Список ожидания (низкий приоритет)", &|| memory_list(5));
    run(areas.registry, "Кэш реестра", &|| nt_set(SYSTEM_REGISTRY_RECONCILIATION_INFORMATION, std::ptr::null_mut(), 0));
    run(areas.combine, "Объединение одинаковых страниц", &|| {
        let mut c = CombineInfo::default();
        nt_set(SYSTEM_COMBINE_PHYSICAL_MEMORY_INFORMATION, (&mut c as *mut CombineInfo).cast(), size_of::<CombineInfo>() as u32)
    });
    Report { freed: crate::mem::status().avail.saturating_sub(before), failed }
}

const SYSTEM_MEMORY_LIST_INFORMATION: u32 = 80;
const SYSTEM_FILE_CACHE_INFORMATION_EX: u32 = 81;
const SYSTEM_COMBINE_PHYSICAL_MEMORY_INFORMATION: u32 = 130;
const SYSTEM_REGISTRY_RECONCILIATION_INFORMATION: u32 = 155;

/// SYSTEM_FILECACHE_INFORMATION (ntexapi.h)
#[repr(C)]
#[derive(Default)]
struct FileCacheInfo {
    current: usize, peak: usize, page_faults: u32, min_ws: usize, max_ws: usize,
    current_with_transition: usize, peak_with_transition: usize, transition_repurpose: u32, flags: u32,
}

/// MEMORY_COMBINE_INFORMATION_EX (ntexapi.h)
#[repr(C)]
#[derive(Default)]
struct CombineInfo { handle: usize, pages_combined: usize, flags: u32 }

/// SYSTEM_MEMORY_LIST_COMMAND: 2 — EmptyWorkingSets, 5 — PurgeLowPriorityStandbyList.
/// 3 (FlushModifiedList) и 4 (PurgeStandbyList) не используем: после них компьютер тормозит.
fn memory_list(cmd: u32) -> bool {
    let mut c = cmd;
    nt_set(SYSTEM_MEMORY_LIST_INFORMATION, (&mut c as *mut u32).cast(), 4)
}

/// `NtSetSystemInformation` из ntdll (в import-библиотеках windows-sys его нет); true — NT_SUCCESS.
fn nt_set(class: u32, buf: *mut c_void, len: u32) -> bool {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    type F = unsafe extern "system" fn(u32, *mut c_void, u32) -> i32;
    static FN: std::sync::OnceLock<Option<F>> = std::sync::OnceLock::new();
    // SAFETY: ntdll загружена в каждый процесс; сигнатура — из ntexapi.h
    let f = *FN.get_or_init(|| unsafe {
        GetProcAddress(GetModuleHandleW(wide("ntdll.dll").as_ptr()), c"NtSetSystemInformation".as_ptr().cast())
            .map(|p| std::mem::transmute::<unsafe extern "system" fn() -> isize, F>(p))
    });
    // SAFETY: буфер нужного класса и размера передаёт вызывающий
    f.is_some_and(|f| unsafe { f(class, buf, len) } >= 0)
}

/// Включить привилегию в токене процесса; false — её у нас нет (не админ).
fn enable_privilege(name: &str) -> bool {
    use windows_sys::Win32::Foundation::{ERROR_NOT_ALL_ASSIGNED, GetLastError, LUID};
    // SAFETY: токен свой, структуры заполнены, хэндл закрываем
    unsafe {
        let mut tok: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut tok) == 0 { return false; }
        let mut luid: LUID = std::mem::zeroed();
        let mut ok = LookupPrivilegeValueW(std::ptr::null(), wide(name).as_ptr(), &mut luid) != 0;
        if ok {
            let tp = TOKEN_PRIVILEGES { PrivilegeCount: 1, Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_ENABLED }] };
            ok = AdjustTokenPrivileges(tok, 0, &tp, 0, std::ptr::null_mut(), std::ptr::null_mut()) != 0 && GetLastError() != ERROR_NOT_ALL_ASSIGNED;
        }
        CloseHandle(tok);
        ok
    }
}

/// SID пользователя процесса (байты), если токен доступен.
fn process_sid(h: HANDLE) -> Option<Vec<u8>> {
    // SAFETY: буфер под TOKEN_USER с запасом и выравниванием u64, хэндл токена закрываем
    unsafe {
        let mut tok: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(h, TOKEN_QUERY, &mut tok) == 0 { return None; }
        let mut buf = [0u64; 64];
        let mut n = 0u32;
        let ok = GetTokenInformation(tok, TokenUser, buf.as_mut_ptr().cast(), size_of_val(&buf) as u32, &mut n) != 0;
        CloseHandle(tok);
        if !ok { return None; }
        let sid = (*(buf.as_ptr() as *const TOKEN_USER)).User.Sid;
        Some(std::slice::from_raw_parts(sid as *const u8, GetLengthSid(sid) as usize).to_vec())
    }
}

/// Для каждого процесса того же пользователя и той же сессии: хэндл (QUERY_LIMITED | SET_QUOTA) и pid.
pub(crate) fn for_own_processes(mut f: impl FnMut(HANDLE, u32)) {
    // SAFETY: буфер pid с размером, хэндлы закрываем
    unsafe {
        let Some(my_sid) = process_sid(GetCurrentProcess()) else { return };
        let mut my_session = 0u32;
        ProcessIdToSessionId(GetCurrentProcessId(), &mut my_session);
        let mut pids = vec![0u32; 8192];
        let mut bytes = 0u32;
        if K32EnumProcesses(pids.as_mut_ptr(), (pids.len() * 4) as u32, &mut bytes) == 0 { return; }
        for &pid in &pids[..bytes as usize / 4] {
            let mut session = u32::MAX;
            if pid == 0 || ProcessIdToSessionId(pid, &mut session) == 0 || session != my_session { continue; }
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_QUOTA, 0, pid);
            if h.is_null() { continue; }
            if process_sid(h).as_deref() == Some(&my_sid[..]) { f(h, pid); }
            CloseHandle(h);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trim_pid_reports_freed() {
        // 64 МБ в рабочем наборе; black_box — иначе release-сборка выбросит неиспользуемый буфер
        let junk = std::hint::black_box(vec![1u8; 64 << 20]);
        let freed = trim_pid(std::process::id()).expect("себя поджать можно");
        assert!(freed >= 32 << 20, "освобождено {freed}");
        drop(junk);
        assert_eq!(trim_pid(0), None, "System Idle не открыть");
    }

    #[test]
    fn whitelist_matches_own_exe() {
        // SAFETY: псевдохэндл своего процесса закрывать не нужно
        let me = image_name(unsafe { GetCurrentProcess() }).expect("имя своего exe");
        assert!(me.ends_with(".exe") && me == me.to_lowercase());
        assert!(excluded(unsafe { GetCurrentProcess() }, &[me]));
        assert!(!excluded(unsafe { GetCurrentProcess() }, &[]));
    }

    #[test]
    fn own_processes_works_without_admin() {
        assert!(own_processes(&[]).failed.is_empty());
    }

    /// Из обычной (не админской) консоли: `cargo test -- --ignored system_needs_privileges`
    #[test]
    #[ignore]
    fn system_needs_privileges() {
        let r = system(Areas::deep(), &[]);
        assert!(r.failed.contains(&"Список ожидания (низкий приоритет)"), "{r:?}");
    }

    /// Из админской консоли: `cargo test -- --ignored system_deep_as_admin`
    #[test]
    #[ignore]
    fn system_deep_as_admin() {
        let r = system(Areas::deep(), &[]);
        assert!(r.failed.is_empty(), "{r:?}");
    }
}
