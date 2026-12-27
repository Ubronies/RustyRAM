//! Установка службы: exe — в Program Files (туда пишут только админы, иначе любой подменил бы
//! exe службы и получил SYSTEM), служба LocalSystem с автозапуском, папка настроек с закрытым DACL.
//! С 0.1.7 там же стоит и сама программа: служба и значок в трее — один exe.
use crate::winsys::wide;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use windows_sys::Win32::System::Services::*;

pub const NAME: &str = "RustyRAM";
const DISPLAY: &str = "RustyRAM — очистка памяти";
const DESCRIPTION: &str = "Помощник RustyRAM: очищает память по порогу и таймеру и по просьбе администратора.";
/// Настройки и журнал службы: SYSTEM и админы — всё, вошедшие пользователи — только читать.
const DATA_SDDL: &str = "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FRFX;;;AU)";

pub fn service_dir() -> PathBuf { crate::winsys::known_folder_program_files().join("RustyRAM") }
pub fn service_exe() -> PathBuf { service_dir().join("RustyRAM.exe") }
pub fn data_dir() -> PathBuf { crate::winsys::known_folder_program_data().join("RustyRAM") }
pub fn log_path() -> PathBuf { data_dir().join("service.log") }

struct Sc(SC_HANDLE);
impl Drop for Sc {
    // SAFETY: хэндл SCM, закрываем один раз
    fn drop(&mut self) { if !self.0.is_null() { unsafe { CloseServiceHandle(self.0) }; } }
}

fn last_err(what: &str) -> String { format!("{what}: {}", std::io::Error::last_os_error()) }

fn scm() -> Result<Sc, String> {
    // SAFETY: локальный SCM
    let h = unsafe { OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_ALL_ACCESS) };
    if h.is_null() { Err(last_err("нужны права администратора")) } else { Ok(Sc(h)) }
}

fn open(scm: &Sc) -> Option<Sc> {
    // SAFETY: имя с NUL
    let h = unsafe { OpenServiceW(scm.0, wide(NAME).as_ptr(), SERVICE_ALL_ACCESS) };
    (!h.is_null()).then_some(Sc(h))
}

fn state(svc: &Sc) -> u32 {
    // SAFETY: выходная структура
    unsafe {
        let mut st: SERVICE_STATUS = std::mem::zeroed();
        if QueryServiceStatus(svc.0, &mut st) == 0 { return 0; }
        st.dwCurrentState
    }
}

fn stop(svc: &Sc) {
    // SAFETY: выходная структура
    unsafe {
        let mut st: SERVICE_STATUS = std::mem::zeroed();
        ControlService(svc.0, SERVICE_CONTROL_STOP, &mut st);
    }
    let t = Instant::now();
    while state(svc) != SERVICE_STOPPED && t.elapsed() < Duration::from_secs(30) { std::thread::sleep(Duration::from_millis(200)); }
}

fn start(svc: &Sc) -> Result<(), String> {
    // SAFETY: без аргументов
    if unsafe { StartServiceW(svc.0, 0, std::ptr::null()) } == 0 { Err(last_err("служба не запустилась")) } else { Ok(()) }
}

/// Служба установлена (для подсказок в окне; права не нужны).
pub fn is_installed() -> bool {
    // SAFETY: только чтение списка служб
    unsafe {
        let m = Sc(OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT));
        if m.0.is_null() { return false; }
        let s = Sc(OpenServiceW(m.0, wide(NAME).as_ptr(), SERVICE_QUERY_STATUS));
        !s.0.is_null()
    }
}

fn same(a: &Path, b: &Path) -> bool { a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy()) }

/// Копия exe на место, с повторами: только что остановленная служба отпускает файл не сразу.
fn copy_exe(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::create_dir_all(to.parent().unwrap()).map_err(|e| format!("{}: {e}", to.display()))?;
    let mut last = String::new();
    for _ in 0..20 {
        match std::fs::copy(from, to) {
            Ok(_) => return Ok(()),
            Err(e) => last = format!("{}: {e}", to.display()),
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Err(last)
}

/// Папке можно доверять: настоящая папка (не junction/симлинк), владелец — SYSTEM или «Администраторы».
/// Чужой владелец вернёт себе права в любой момент и подсунет ссылку — SYSTEM писал бы куда угодно.
pub fn trusted(dir: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::*;
    use windows_sys::Win32::Security::*;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    let Ok(m) = std::fs::symlink_metadata(dir) else { return false };
    if !m.is_dir() || m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 { return false; }
    // SAFETY: выходные указатели; дескриптор освобождаем LocalFree, owner указывает внутрь него
    unsafe {
        let (mut owner, mut sd) = (std::ptr::null_mut(), std::ptr::null_mut());
        if GetNamedSecurityInfoW(wide(&dir.to_string_lossy()).as_ptr(), SE_FILE_OBJECT, OWNER_SECURITY_INFORMATION,
            &mut owner, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), &mut sd) != 0 { return false; }
        let ok = IsWellKnownSid(owner, WinLocalSystemSid) != 0 || IsWellKnownSid(owner, WinBuiltinAdministratorsSid) != 0;
        LocalFree(sd);
        ok
    }
}

/// Папка настроек службы: чужую (создал пользователь до установки, или ссылку) — убрать в сторону,
/// свою — владелец «Администраторы», запись только SYSTEM и админам. Зовут установка и служба при старте.
pub fn secure_data_dir() -> Result<(), String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::*;
    use windows_sys::Win32::Security::*;
    let dir = data_dir();
    if std::fs::symlink_metadata(&dir).is_ok() && !trusted(&dir) {
        let aside = dir.with_file_name(format!("RustyRAM.untrusted-{}", crate::service::server::now_s()));
        std::fs::rename(&dir, &aside).map_err(|e| format!("{} принадлежит не администратору и не убирается: {e}", dir.display()))?;
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    // SAFETY: дескриптор от ConvertString…, DACL указывает внутрь него; освобождаем LocalFree
    unsafe {
        let mut sd = std::ptr::null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(wide(DATA_SDDL).as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut()) == 0 {
            return Err(last_err("DACL"));
        }
        let (mut present, mut dacl, mut def) = (0, std::ptr::null_mut(), 0);
        GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut def);
        let (mut owner, mut odef) = (std::ptr::null_mut(), 0);
        GetSecurityDescriptorOwner(sd, &mut owner, &mut odef);
        let r = SetNamedSecurityInfoW(wide(&dir.to_string_lossy()).as_ptr().cast_mut(), SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION, owner, std::ptr::null_mut(), dacl, std::ptr::null_mut());
        LocalFree(sd);
        if r != 0 { return Err(format!("права на {}: ошибка {r}", dir.display())); }
    }
    Ok(())
}

/// Поставить или обновить службу и запустить. Нужны права администратора.
pub fn install_service() -> Result<(), String> {
    let m = scm()?;
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let dest = service_exe();
    let existing = open(&m);
    if let Some(s) = &existing { stop(s); }
    if !same(&me, &dest) { copy_exe(&me, &dest)?; }
    secure_data_dir()?;
    let cmd = wide(&format!("\"{}\" --service", dest.display()));
    let svc = match existing {
        Some(s) => {
            // SAFETY: путь с NUL, остальное «не менять»
            unsafe {
                ChangeServiceConfigW(s.0, SERVICE_NO_CHANGE, SERVICE_AUTO_START, SERVICE_NO_CHANGE, cmd.as_ptr(),
                    std::ptr::null(), std::ptr::null_mut(), std::ptr::null(), std::ptr::null(), std::ptr::null(), std::ptr::null());
            }
            s
        }
        None => {
            // SAFETY: строки с NUL; учётка null — LocalSystem
            let h = unsafe {
                CreateServiceW(m.0, wide(NAME).as_ptr(), wide(DISPLAY).as_ptr(), SERVICE_ALL_ACCESS, SERVICE_WIN32_OWN_PROCESS,
                    SERVICE_AUTO_START, SERVICE_ERROR_NORMAL, cmd.as_ptr(), std::ptr::null(), std::ptr::null_mut(),
                    std::ptr::null(), std::ptr::null(), std::ptr::null())
            };
            if h.is_null() { return Err(last_err("служба не создалась")); }
            Sc(h)
        }
    };
    let mut desc = wide(DESCRIPTION);
    let mut actions = [SC_ACTION { Type: SC_ACTION_RESTART, Delay: 60_000 }; 3];
    // SAFETY: структуры ссылаются на живые буферы до конца вызова
    unsafe {
        let d = SERVICE_DESCRIPTIONW { lpDescription: desc.as_mut_ptr() };
        ChangeServiceConfig2W(svc.0, SERVICE_CONFIG_DESCRIPTION, (&d as *const SERVICE_DESCRIPTIONW).cast());
        let f = SERVICE_FAILURE_ACTIONSW { dwResetPeriod: 86_400, lpRebootMsg: std::ptr::null_mut(), lpCommand: std::ptr::null_mut(),
            cActions: 3, lpsaActions: actions.as_mut_ptr() };
        ChangeServiceConfig2W(svc.0, SERVICE_CONFIG_FAILURE_ACTIONS, (&f as *const SERVICE_FAILURE_ACTIONSW).cast());
    }
    start(&svc)
}

/// Остановить и удалить службу. Exe остаётся: с 0.1.7 в той же папке живёт сама программа.
/// Настройки в ProgramData тоже остаются.
pub fn uninstall_service() -> Result<(), String> {
    let m = scm()?;
    if let Some(s) = open(&m) {
        stop(&s);
        // SAFETY: хэндл службы с DELETE
        if unsafe { DeleteService(s.0) } == 0 { return Err(last_err("служба не удалилась")); }
    }
    Ok(())
}

/// Удаление программы целиком: папка в Program Files (служба уже удалена).
pub fn remove_program_files() -> Result<(), String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    remove_service_files(&service_dir(), &me);
    Ok(())
}

/// Убрать папку после выхода всех, кто запущен из неё: cmd раз в секунду пробует удалить её, пока не выйдет (до 1000 раз):
/// окно «RustyRAM удалён» держит exe, пока его не закроют. Удалилась — cmd сразу выходит, чтобы не стереть новую установку.
pub fn remove_dir_later(dir: &Path) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let d = dir.display();
    let _ = std::process::Command::new("cmd")
        .raw_arg(format!("/c for /l %i in (1,1,1000) do @(ping -n 2 127.0.0.1 >nul & rmdir /s /q \"{d}\" 2>nul & if not exist \"{d}\" exit)"))
        .current_dir(std::env::temp_dir()).creation_flags(CREATE_NO_WINDOW).spawn();
}

/// Убрать папку программы в Program Files. Запущены из неё — свой exe не удалить, пока работает:
/// удалит cmd после нашего выхода. Иначе — сразу, с повторами: остановленная служба отпускает exe не мгновенно.
fn remove_service_files(dir: &Path, me: &Path) {
    if me.starts_with(dir) { return remove_dir_later(dir); }
    for _ in 0..20 {
        if std::fs::remove_dir_all(dir).is_ok() || !dir.exists() { return; }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// Новый exe на месте: служба работала — перезапустить, чтобы она шла уже из него.
pub fn restart_if_running() -> Result<(), String> {
    let m = scm()?;
    match open(&m) {
        Some(s) if state(&s) == SERVICE_RUNNING => { stop(&s); start(&s) }
        _ => Ok(()),
    }
}

/// «Запустить службу» из настроек.
pub fn restart_service() -> Result<(), String> {
    let m = scm()?;
    let s = open(&m).ok_or("службы нет")?;
    stop(&s);
    start(&s)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Удаляем службу из её же exe — файл занят, удаляем после выхода; из другого exe — сразу.
    #[test]
    fn service_files_removed() {
        let d = tempfile::tempdir().unwrap();
        let now = d.path().join("now");
        std::fs::create_dir_all(&now).unwrap();
        std::fs::write(now.join("RustyRAM.exe"), b"x").unwrap();
        remove_service_files(&now, &d.path().join("elsewhere.exe"));
        assert!(!now.exists(), "из другого exe — сразу");

        let later = d.path().join("later");
        std::fs::create_dir_all(&later).unwrap();
        std::fs::write(later.join("RustyRAM.exe"), b"x").unwrap();
        remove_service_files(&later, &later.join("RustyRAM.exe"));
        assert!(later.exists(), "свой exe ещё работает — не сразу");
        let t = Instant::now();
        while later.exists() && t.elapsed() < Duration::from_secs(10) { std::thread::sleep(Duration::from_millis(200)); }
        assert!(!later.exists(), "после выхода — удалена");
    }

    #[test]
    fn untrusted_data_dirs() {
        // ProgramData принадлежит SYSTEM — доверяем
        assert!(trusted(&crate::winsys::known_folder_program_data()));
        let d = tempfile::tempdir().unwrap();
        assert!(!trusted(&d.path().join("нет")), "несуществующая");
        // папку создал обычный пользователь — он владелец и вернёт себе права
        // SAFETY: без аргументов
        if unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() } == 0 { assert!(!trusted(d.path()), "своя папка"); }
        // junction ведёт куда угодно — SYSTEM писал бы по ссылке
        let j = d.path().join("j");
        let ok = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&j).arg(crate::winsys::known_folder_program_data())
            .output().unwrap().status.success();
        assert!(ok && !trusted(&j), "junction");
    }
}
