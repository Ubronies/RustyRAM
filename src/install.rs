//! «Установка» без установщика, как у RustyRDP: exe копируется в %LOCALAPPDATA%\Programs\RustyRAM,
//! ярлыки — в «Пуск → Rusty Inc» (общая папка моих программ; «Пуск» показывает только один уровень папок,
//! поэтому «Удалить RustyRAM» лежит рядом, а не в подпапке). Плюс запись в «Параметры → Приложения».
//! Права администратора не нужны: всё в профиле пользователя и HKCU.
use rustyram::winsys;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use windows_sys::Win32::System::Registry::{RegDeleteTreeW, RegGetValueW, RegSetKeyValueW, RRF_RT_REG_SZ, HKEY_CURRENT_USER, REG_DWORD, REG_SZ};
use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, IDYES, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_YESNO};

pub const UNINSTALL_ARG: &str = "--uninstall";
/// Новая копия после установки — сразу с окном настроек: видно, что программа на месте.
pub const SETTINGS_ARG: &str = "--settings";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\RustyRAM";

use rustyram::winsys::wide;

pub fn install_dir() -> PathBuf { winsys::known_folder_local_appdata().join("Programs").join("RustyRAM") }
pub fn installed_exe() -> PathBuf { install_dir().join("RustyRAM.exe") }

fn rusty_inc() -> PathBuf { winsys::known_folder_roaming_appdata().join(r"Microsoft\Windows\Start Menu\Programs\Rusty Inc") }
fn shortcut_path() -> PathBuf { rusty_inc().join("RustyRAM.lnk") }
fn uninstall_shortcut_path() -> PathBuf { rusty_inc().join("Удалить RustyRAM.lnk") }

/// PowerShell-строка в одинарных кавычках.
fn ps_quote(s: &str) -> String { format!("'{}'", s.replace('\'', "''")) }

fn uninstall_command(exe: &Path) -> String { format!("\"{}\" {UNINSTALL_ARG}", exe.display()) }

fn same(a: &Path, b: &Path) -> bool { a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy()) }

/// Запущены из папки установки.
pub fn is_installed() -> bool { std::env::current_exe().is_ok_and(|e| same(&e, &installed_exe())) }

/// Сборка разработчика (target\debug|release) — её не предлагаем ставить.
pub fn is_dev_build() -> bool {
    std::env::current_exe().is_ok_and(|e| e.to_string_lossy().to_lowercase().contains(r"\target\"))
}

fn shortcut(lnk: &Path, target: &Path, args: &str, desc: &str) -> Result<(), String> {
    let script = format!(
        "$s = (New-Object -ComObject WScript.Shell).CreateShortcut({}); $s.TargetPath = {}; $s.Arguments = {}; \
         $s.WorkingDirectory = {}; $s.IconLocation = {}; $s.Description = {}; $s.Save()",
        ps_quote(&lnk.to_string_lossy()), ps_quote(&target.to_string_lossy()), ps_quote(args),
        ps_quote(&target.parent().unwrap_or(Path::new(".")).to_string_lossy()),
        ps_quote(&format!("{},0", target.display())), ps_quote(desc),
    );
    let out = Command::new("powershell").args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW).output().map_err(|e| format!("PowerShell не запустился: {e}"))?;
    if !out.status.success() { return Err(format!("ярлык не создался: {}", String::from_utf8_lossy(&out.stderr).trim())); }
    Ok(())
}

fn reg_sz(name: &str, val: &str) {
    let (k, n, v) = (wide(UNINSTALL_KEY), wide(name), wide(val));
    // SAFETY: строки с NUL живут до конца вызова, размер — в байтах вместе с NUL
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, k.as_ptr(), n.as_ptr(), REG_SZ, v.as_ptr().cast(), (v.len() * 2) as u32) };
}

fn reg_dword(name: &str, val: u32) {
    let (k, n) = (wide(UNINSTALL_KEY), wide(name));
    // SAFETY: DWORD по указателю, 4 байта
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, k.as_ptr(), n.as_ptr(), REG_DWORD, (&val as *const u32).cast(), 4) };
}

/// Новая версия установленной программы запущена впервые — Windows показывает старый значок из своего кэша
/// («Пуск», Проводник, панель задач). Пересоздаём ярлыки (заодно появится «Удалить», если его не было)
/// и `ie4uinit -show` просит Windows перечитать значки. В фоне: PowerShell для ярлыков небыстрый.
pub fn refresh_icons_if_updated() {
    let (k, n) = (wide(UNINSTALL_KEY), wide("DisplayVersion"));
    let mut buf = [0u16; 32];
    let mut len = (buf.len() * 2) as u32;
    // SAFETY: строки с NUL, буфер и его размер в байтах
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, k.as_ptr(), n.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut len) };
    let old = String::from_utf16_lossy(&buf[..(len as usize / 2).saturating_sub(1)]);
    if r == 0 && old == env!("CARGO_PKG_VERSION") { return; }
    std::thread::spawn(|| {
        // удаляем и создаём заново: перезапись того же .lnk «Пуск» может не заметить
        let _ = std::fs::remove_file(shortcut_path());
        let _ = std::fs::remove_file(uninstall_shortcut_path());
        let _ = shortcuts(&installed_exe());
        // закреплённый на панели задач ярлык только перезаписываем: удалённый — открепится
        let pinned = winsys::known_folder_roaming_appdata().join(r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar\RustyRAM.lnk");
        if pinned.exists() { let _ = shortcut(&pinned, &installed_exe(), "", "RustyRAM — очистка памяти"); }
        let _ = Command::new("ie4uinit.exe").arg("-show").creation_flags(CREATE_NO_WINDOW).spawn();
    });
}

fn shortcuts(target: &Path) -> Result<(), String> {
    std::fs::create_dir_all(rusty_inc()).map_err(|e| e.to_string())?;
    shortcut(&shortcut_path(), target, "", "RustyRAM — очистка памяти")?;
    shortcut(&uninstall_shortcut_path(), target, UNINSTALL_ARG, "Удалить RustyRAM")
}

/// Запись в «Параметры → Приложения» (и «Удалить» в контекстном меню ярлыка в «Пуске»).
pub fn register_uninstall() {
    let exe = installed_exe();
    reg_sz("DisplayName", "RustyRAM");
    reg_sz("DisplayVersion", env!("CARGO_PKG_VERSION"));
    reg_sz("Publisher", "Rusty Inc");
    reg_sz("DisplayIcon", &format!("{},0", exe.display()));
    reg_sz("InstallLocation", &install_dir().to_string_lossy());
    reg_sz("UninstallString", &uninstall_command(&exe));
    reg_sz("URLInfoAbout", env!("CARGO_PKG_REPOSITORY"));
    reg_dword("NoModify", 1);
    reg_dword("NoRepair", 1);
    reg_dword("EstimatedSize", std::fs::metadata(&exe).map(|m| (m.len() / 1024) as u32).unwrap_or(0));
}

/// Копирует себя в папку установки, создаёт ярлыки и запись для удаления. Возвращает путь к копии.
pub fn install() -> Result<PathBuf, String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let target = installed_exe();
    std::fs::create_dir_all(install_dir()).map_err(|e| e.to_string())?;
    if !same(&me, &target) { std::fs::copy(&me, &target).map_err(|e| format!("не скопировался exe: {e}"))?; }
    shortcuts(&target)?;
    register_uninstall();
    Ok(target)
}

pub fn launch(exe: &Path, arg: &str) -> Result<(), String> { Command::new(exe).arg(arg).spawn().map(drop).map_err(|e| e.to_string()) }

fn message(text: &str, flags: u32) -> i32 {
    let (t, c) = (wide(text), wide("RustyRAM"));
    // SAFETY: строки с NUL, окна-владельца нет
    unsafe { MessageBoxW(std::ptr::null_mut(), t.as_ptr(), c.as_ptr(), flags) }
}

/// `RustyRAM.exe --uninstall`: спросить, закрыть работающую копию, убрать программу и её настройки.
/// Службу не трогает: её ставил администратор, и удалять её — ему (в настройках, «Служба»).
pub fn uninstall() {
    let svc = if rustyram::service::install::is_installed() { "\n\nСлужба RustyRAM останется: её удаляет администратор в настройках программы." } else { "" };
    if message(&format!("Удалить RustyRAM?{svc}"), MB_YESNO | MB_ICONQUESTION) != IDYES { return; }
    crate::tray::ask_running_to_quit();
    let _ = winsys::set_autostart(false);
    let _ = std::fs::remove_file(shortcut_path());
    let _ = std::fs::remove_file(uninstall_shortcut_path());
    let _ = std::fs::remove_dir(rusty_inc()); // только если там больше нет моих программ
    let k = wide(UNINSTALL_KEY);
    // SAFETY: строка с NUL
    unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, k.as_ptr()) };
    if let Some(d) = rustyram::settings::Settings::path().parent() { let _ = std::fs::remove_dir_all(d); }
    let dir = install_dir();
    if std::env::current_exe().is_ok_and(|e| e.starts_with(&dir)) {
        // свой exe, пока он запущен, не удалить: cmd подождёт ~2 с, пока мы выйдем
        let _ = Command::new("cmd").raw_arg(format!("/c ping -n 3 127.0.0.1 >nul & rmdir /s /q \"{}\"", dir.display()))
            .current_dir(std::env::temp_dir()).creation_flags(CREATE_NO_WINDOW).spawn();
    } else {
        let _ = std::fs::remove_dir_all(&dir);
    }
    message("RustyRAM удалён.", MB_OK | MB_ICONINFORMATION);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_for_powershell() { assert_eq!(ps_quote(r"C:\Users\O'Neil\a.lnk"), r"'C:\Users\O''Neil\a.lnk'"); }

    #[test]
    fn shortcuts_straight_in_rusty_inc() {
        assert!(shortcut_path().ends_with(r"Programs\Rusty Inc\RustyRAM.lnk"), "{}", shortcut_path().display());
        assert!(uninstall_shortcut_path().ends_with(r"Programs\Rusty Inc\Удалить RustyRAM.lnk"));
        assert!(shortcut_path().is_absolute());
    }

    #[test]
    fn installs_into_local_programs() {
        assert!(installed_exe().ends_with(r"AppData\Local\Programs\RustyRAM\RustyRAM.exe"), "{}", installed_exe().display());
    }

    #[test]
    fn uninstall_string_quoted() {
        assert_eq!(uninstall_command(Path::new(r"C:\a b\RustyRAM.exe")), r#""C:\a b\RustyRAM.exe" --uninstall"#);
    }
}
