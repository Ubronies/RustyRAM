//! Мелкие обёртки над Windows: известные папки, автозапуск, версия системы.
use std::io;
use std::path::PathBuf;
use std::ptr::null_mut;
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::UI::Shell::{FOLDERID_CommonPrograms, FOLDERID_LocalAppData, FOLDERID_ProgramData, FOLDERID_ProgramFiles, FOLDERID_RoamingAppData, SHGetKnownFolderPath};
use windows_sys::core::GUID;

/// Строка для WinAPI: UTF-16 с нулём на конце.
pub fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain([0]).collect() }

fn known_folder(id: &GUID) -> PathBuf {
    let mut p = null_mut();
    // SAFETY: p заполняет Shell, освобождаем CoTaskMemFree в любом случае (так велит MSDN)
    unsafe {
        let ok = SHGetKnownFolderPath(id, 0, null_mut(), &mut p) == 0;
        let path = if ok {
            let len = (0..).take_while(|&i| *p.add(i) != 0).count();
            Some(PathBuf::from(String::from_utf16_lossy(std::slice::from_raw_parts(p, len))))
        } else { None };
        CoTaskMemFree(p.cast());
        // нарочно: без Shell (служба, урезанная система) — профиль пользователя
        path.unwrap_or_else(|| PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default()))
    }
}

pub fn known_folder_local_appdata() -> PathBuf { known_folder(&FOLDERID_LocalAppData) }
pub fn known_folder_program_data() -> PathBuf { known_folder(&FOLDERID_ProgramData) }
pub fn known_folder_program_files() -> PathBuf { known_folder(&FOLDERID_ProgramFiles) }
/// «Пуск → Программы» для всех пользователей (писать — только администратору).
pub fn known_folder_common_programs() -> PathBuf { known_folder(&FOLDERID_CommonPrograms) }
/// %APPDATA% от самой Windows: переменная окружения у процесса бывает странной (MSIX-песочница).
pub fn known_folder_roaming_appdata() -> PathBuf { known_folder(&FOLDERID_RoamingAppData) }

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

fn check(r: u32) -> io::Result<()> {
    if r == 0 { Ok(()) } else { Err(io::Error::from_raw_os_error(r as i32)) }
}

/// Автозапуск через HKCU\...\Run; путь — к текущему exe, в кавычках.
pub fn set_autostart(on: bool) -> io::Result<()> {
    let (key, name) = (wide(RUN), wide("RustyRAM"));
    // SAFETY: строки с NUL живут до конца вызова
    unsafe {
        if !on {
            let r = RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr());
            return if r == 2 /* ERROR_FILE_NOT_FOUND */ { Ok(()) } else { check(r) };
        }
        let exe = std::env::current_exe()?;
        let val = wide(&format!("\"{}\"", exe.display()));
        check(RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), REG_SZ, val.as_ptr().cast(), (val.len() * 2) as u32))
    }
}

/// Автозапуск в реестре на самом деле есть (у неустановленной копии настройка включена, а записи может не быть).
pub fn autostart_on() -> bool {
    let (key, name) = (wide(RUN), wide("RustyRAM"));
    // SAFETY: строки с NUL; спрашиваем только, есть ли значение
    unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), RRF_RT_REG_SZ, null_mut(), null_mut(), null_mut()) == 0 }
}

/// Windows Server: там служба не ставит очистку на паузу из-за игры в чьём-то одном сеансе.
pub fn is_server() -> bool {
    use windows_sys::Win32::UI::Shell::{IsOS, OS_ANYSERVER};
    // SAFETY: без указателей
    unsafe { IsOS(OS_ANYSERVER) != 0 }
}

/// Windows 10: сборка ниже 22000 (11-я так и осталась «10.0» в номере версии).
pub fn is_win10() -> bool {
    let (key, val) = (wide(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion"), wide("CurrentBuildNumber"));
    let mut buf = [0u16; 16];
    let mut n = (buf.len() * 2) as u32;
    // SAFETY: буфер на 16 UTF-16 символов, размер в байтах передан
    let r = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), val.as_ptr(), RRF_RT_REG_SZ, null_mut(), buf.as_mut_ptr().cast(), &mut n) };
    let build: u32 = String::from_utf16_lossy(&buf[..(n as usize / 2).saturating_sub(1)]).parse().unwrap_or(22000);
    r == 0 && build < 22000
}

/// Тёмная тема приложений в Windows (Параметры → Персонализация → Цвета).
pub fn system_dark() -> bool {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    let (key, name) = (wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"), wide("AppsUseLightTheme"));
    let (mut light, mut size) = (1u32, 4u32);
    // SAFETY: строки с NUL, выход — DWORD на 4 байта
    unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), RRF_RT_REG_DWORD, null_mut(), (&mut light as *mut u32).cast(), &mut size) };
    light == 0
}

/// Запустить `exe args` с правами администратора (окно UAC) и дождаться. `None` — отказались в UAC или не запустилось.
pub fn run_elevated(exe: &std::path::Path, args: &str) -> Option<u32> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
    let h = runas(exe, args)?;
    // SAFETY: хэндл процесса наш, закрываем сами
    unsafe {
        WaitForSingleObject(h, INFINITE);
        let mut code = 1u32;
        GetExitCodeProcess(h, &mut code);
        CloseHandle(h);
        Some(code)
    }
}

/// Запустить с правами администратора и не ждать; false — в UAC отказались.
pub fn start_elevated(exe: &std::path::Path, args: &str) -> bool {
    // SAFETY: хэндл процесса наш
    runas(exe, args).map(|h| unsafe { windows_sys::Win32::Foundation::CloseHandle(h) }).is_some()
}

/// ShellExecuteEx «runas» (окно UAC); хэндл процесса — закрыть вызывающему.
fn runas(exe: &std::path::Path, args: &str) -> Option<windows_sys::Win32::Foundation::HANDLE> {
    use windows_sys::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
    let (verb, file, params) = (wide("runas"), wide(&exe.to_string_lossy()), wide(args));
    // SAFETY: строки живут до конца функции
    unsafe {
        let mut si: SHELLEXECUTEINFOW = std::mem::zeroed();
        si.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
        si.fMask = SEE_MASK_NOCLOSEPROCESS;
        (si.lpVerb, si.lpFile, si.lpParameters, si.nShow) = (verb.as_ptr(), file.as_ptr(), params.as_ptr(), 1);
        (ShellExecuteExW(&mut si) != 0 && !si.hProcess.is_null()).then_some(si.hProcess)
    }
}

/// Токен своего процесса — для проверок прав.
fn with_own_token<T>(f: impl FnOnce(windows_sys::Win32::Foundation::HANDLE) -> T) -> Option<T> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Security::TOKEN_QUERY;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    // SAFETY: свой токен, закрываем сами
    unsafe {
        let mut tok = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) == 0 { return None; }
        let r = f(tok);
        CloseHandle(tok);
        Some(r)
    }
}

/// Программа запущена с правами администратора (UAC их включил).
pub fn is_elevated() -> bool {
    use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TokenElevation};
    with_own_token(|tok| {
        let mut e = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut n = 0;
        // SAFETY: выходная структура своего размера
        unsafe { GetTokenInformation(tok, TokenElevation, (&mut e as *mut TOKEN_ELEVATION).cast(), size_of::<TOKEN_ELEVATION>() as u32, &mut n) != 0 && e.TokenIsElevated != 0 }
    }).unwrap_or(false)
}

/// Пользователь — администратор этого компьютера (может получить права через UAC без чужого пароля).
pub fn in_admin_group() -> bool {
    // SAFETY: токен открыт with_own_token с TOKEN_QUERY
    with_own_token(|t| unsafe { crate::service::server::token_is_admin(t) }.admin).unwrap_or(false)
}

/// Щит UAC из самой Windows (тот, что на кнопках «нужны права администратора»): (сторона, RGBA).
pub fn shield_rgba() -> Option<(u32, Vec<u8>)> {
    use windows_sys::Win32::UI::Shell::{SHGSI_ICON, SHGetStockIconInfo, SHSTOCKICONINFO, SIID_SHIELD};
    // SAFETY: структура с размером; значок отдаём icon_rgba, она его и уничтожит
    unsafe {
        let mut si: SHSTOCKICONINFO = std::mem::zeroed();
        si.cbSize = size_of::<SHSTOCKICONINFO>() as u32;
        // большой (32 px): Slint уменьшит сам, на 150 % и 200 % останется чётким
        if SHGetStockIconInfo(SIID_SHIELD, SHGSI_ICON, &mut si) != 0 || si.hIcon.is_null() { return None; }
        icon_rgba(si.hIcon)
    }
}

/// Значок программы по пути к exe (большой, 32 px), как в Проводнике; нет — None.
pub fn file_icon_rgba(path: &str) -> Option<(u32, Vec<u8>)> {
    use windows_sys::Win32::UI::Shell::{SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGetFileInfoW};
    let w = wide(path);
    // SAFETY: строка с нулём, выходная структура нужного размера; значок отдаём icon_rgba.
    // SHGetFileInfo без COM в потоке молча не находит значки: включаем (уже включён — ничего не меняет)
    unsafe {
        windows_sys::Win32::System::Com::CoInitializeEx(std::ptr::null(), windows_sys::Win32::System::Com::COINIT_APARTMENTTHREADED as u32);
        let mut fi: SHFILEINFOW = std::mem::zeroed();
        if SHGetFileInfoW(w.as_ptr(), 0, &mut fi, size_of::<SHFILEINFOW>() as u32, SHGFI_ICON | SHGFI_LARGEICON) == 0 || fi.hIcon.is_null() { return None; }
        icon_rgba(fi.hIcon)
    }
}

/// Описание файла из exe («Microsoft Edge») — им программу называет диспетчер задач; нет — None.
pub fn file_description(path: &str) -> Option<String> {
    use windows_sys::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
    let w = wide(path);
    // SAFETY: строки с NUL; буфер выровнен и нужного размера, указатели из VerQueryValueW смотрят в него же
    unsafe {
        let n = GetFileVersionInfoSizeW(w.as_ptr(), null_mut());
        if n == 0 { return None; }
        let mut buf = vec![0u32; n.div_ceil(4) as usize];
        if GetFileVersionInfoW(w.as_ptr(), 0, n, buf.as_mut_ptr().cast()) == 0 { return None; }
        let query = |key: &str| {
            let (mut p, mut len) = (null_mut::<std::ffi::c_void>(), 0u32);
            let ok = VerQueryValueW(buf.as_ptr().cast(), wide(key).as_ptr(), &mut p, &mut len) != 0;
            (ok && !p.is_null() && len > 0).then_some((p.cast::<u16>().cast_const(), len as usize))
        };
        // первый язык из таблицы; длина у неё в байтах, у строк — в символах
        let (lang, _) = query(r"\VarFileInfo\Translation").filter(|(_, len)| *len >= 4)?;
        let (text, len) = query(&format!(r"\StringFileInfo\{:04x}{:04x}\FileDescription", *lang, *lang.add(1)))?;
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
        let s = s.split('\0').next().unwrap_or_default().trim();
        (!s.is_empty()).then(|| s.to_string())
    }
}

/// HICON → RGBA (сторона, пиксели); значок уничтожает.
/// SAFETY: `icon` — живой значок, принадлежит нам.
unsafe fn icon_rgba(icon: windows_sys::Win32::UI::WindowsAndMessaging::HICON) -> Option<(u32, Vec<u8>)> {
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, ICONINFO};
    // SAFETY: значок, битмапы и DC освобождаем сами
    unsafe {
        let mut ii: ICONINFO = std::mem::zeroed();
        let got = GetIconInfo(icon, &mut ii) != 0;
        DestroyIcon(icon);
        if !got { return None; }
        let mut bm: BITMAP = std::mem::zeroed();
        GetObjectW(ii.hbmColor, size_of::<BITMAP>() as i32, (&mut bm as *mut BITMAP).cast());
        let side = bm.bmWidth.max(0) as u32;
        let mut px = vec![0u8; (side * side * 4) as usize];
        let mut bi: BITMAPINFO = std::mem::zeroed();
        bi.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: side as i32, biHeight: -(side as i32), // сверху вниз
            biPlanes: 1, biBitCount: 32, biCompression: BI_RGB, ..std::mem::zeroed()
        };
        let dc = GetDC(null_mut());
        let rows = GetDIBits(dc, ii.hbmColor, 0, side, px.as_mut_ptr().cast(), &mut bi, DIB_RGB_COLORS);
        ReleaseDC(null_mut(), dc);
        DeleteObject(ii.hbmColor);
        DeleteObject(ii.hbmMask);
        if side == 0 || rows as u32 != side { return None; }
        px.chunks_mut(4).for_each(|p| p.swap(0, 2)); // BGRA → RGBA
        // старые значки без альфа-канала: иначе были бы целиком прозрачными
        if px.chunks(4).all(|p| p[3] == 0) { px.chunks_mut(4).for_each(|p| p[3] = 255); }
        Some((side, px))
    }
}

/// Местное время: минут с полуночи.
pub fn local_minutes() -> u32 {
    // SAFETY: структура на стеке
    let t = unsafe {
        let mut t: windows_sys::Win32::Foundation::SYSTEMTIME = std::mem::zeroed();
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t);
        t
    };
    t.wHour as u32 * 60 + t.wMinute as u32
}

/// Ноутбук сейчас от батареи (нет сети). Настольный или неизвестно — false.
pub fn on_battery() -> bool {
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    // SAFETY: структура на стеке
    unsafe {
        let mut st: SYSTEM_POWER_STATUS = std::mem::zeroed();
        GetSystemPowerStatus(&mut st) != 0 && st.ACLineStatus == 0
    }
}

/// Батарея есть вообще (у настольного — нет). Неизвестно — считаем, что есть.
pub fn has_battery() -> bool {
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    // SAFETY: структура на стеке
    unsafe {
        let mut st: SYSTEM_POWER_STATUS = std::mem::zeroed();
        // 128 — «системной батареи нет»
        GetSystemPowerStatus(&mut st) == 0 || st.BatteryFlag == 255 || st.BatteryFlag & 128 == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shield_icon_loads() {
        let (side, px) = shield_rgba().expect("у Windows есть щит UAC");
        assert!(side >= 16 && px.len() == (side * side * 4) as usize);
        assert!(px.chunks(4).any(|p| p[3] > 0), "значок не пустой");
        assert!(px.chunks(4).any(|p| p[3] == 0), "у значка прозрачный фон");
    }

    #[test]
    fn exe_icon_loads() {
        let exe = std::env::var("SystemRoot").unwrap_or(r"C:\Windows".into()) + r"\explorer.exe";
        let (side, px) = file_icon_rgba(&exe).expect("у Проводника есть значок");
        assert!(side >= 16 && px.chunks(4).any(|p| p[3] > 0));
    }
}
