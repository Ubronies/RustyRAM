//! Установка без установщика: exe — в `Program Files\RustyRAM` (туда же, где служба: это один exe),
//! ярлыки — в общий «Пуск → Rusty Inc» (общая папка моих программ; «Пуск» показывает только один
//! уровень папок, поэтому «Удалить RustyRAM» лежит рядом). Плюс запись в «Параметры → Приложения» (HKLM).
//! Писать туда может только администратор: значит, никакая программа пользователя не подменит exe,
//! который потом запускается с правами (служба, задача «без UAC»). Ставит и обновляет — копия этого же
//! exe, запущенная через UAC с `--install` / `--update`; программа в трее работает с обычными правами.
//! До 0.1.7 программа стояла в профиле пользователя — такую установку убираем при переезде.
use rustyram::service::install::{remove_dir_later, restart_if_running, service_dir, service_exe};
use rustyram::winsys::{self, wide};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use windows_sys::Win32::System::Registry::{RegDeleteTreeW, RegGetValueW, RegSetKeyValueW, RRF_RT_REG_SZ, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, REG_DWORD, REG_SZ};
use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, IDYES, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_YESNO};

pub const UNINSTALL_ARG: &str = "--uninstall";
/// Новая копия после установки — сразу с окном настроек: видно, что программа на месте.
pub const SETTINGS_ARG: &str = "--settings";
/// Режимы, которые запускаются через UAC.
pub const INSTALL_ARG: &str = "--install";
pub const UPDATE_ARG: &str = "--update";
pub const UNINSTALL_SYSTEM_ARG: &str = "--uninstall-system";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\RustyRAM";

pub fn install_dir() -> PathBuf { service_dir() }
pub fn installed_exe() -> PathBuf { service_exe() }

fn rusty_inc() -> PathBuf { winsys::known_folder_common_programs().join("Rusty Inc") }
fn shortcut_path() -> PathBuf { rusty_inc().join("RustyRAM.lnk") }
fn uninstall_shortcut_path() -> PathBuf { rusty_inc().join("Удалить RustyRAM.lnk") }

/// Установка до 0.1.7: в профиле пользователя.
fn legacy_dir() -> PathBuf { winsys::known_folder_local_appdata().join("Programs").join("RustyRAM") }
fn legacy_rusty_inc() -> PathBuf { winsys::known_folder_roaming_appdata().join(r"Microsoft\Windows\Start Menu\Programs\Rusty Inc") }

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
    unsafe { RegSetKeyValueW(HKEY_LOCAL_MACHINE, k.as_ptr(), n.as_ptr(), REG_SZ, v.as_ptr().cast(), (v.len() * 2) as u32) };
}

fn reg_dword(name: &str, val: u32) {
    let (k, n) = (wide(UNINSTALL_KEY), wide(name));
    // SAFETY: DWORD по указателю, 4 байта
    unsafe { RegSetKeyValueW(HKEY_LOCAL_MACHINE, k.as_ptr(), n.as_ptr(), REG_DWORD, (&val as *const u32).cast(), 4) };
}

fn reg_delete(root: HKEY) {
    let k = wide(UNINSTALL_KEY);
    // SAFETY: строка с NUL
    unsafe { RegDeleteTreeW(root, k.as_ptr()) };
}

/// Версия установленной копии из «Параметров → Приложения» (читать может любой).
fn registered_version() -> Option<String> {
    let (k, n) = (wide(UNINSTALL_KEY), wide("DisplayVersion"));
    let mut buf = [0u16; 32];
    let mut len = (buf.len() * 2) as u32;
    // SAFETY: строки с NUL, буфер и его размер в байтах
    let r = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, k.as_ptr(), n.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut len) };
    (r == 0).then(|| String::from_utf16_lossy(&buf[..(len as usize / 2).saturating_sub(1)]))
}

#[derive(Debug, PartialEq)]
pub enum Start { Here, Install { first: bool }, RunInstalled }

/// Что делать при обычном запуске. `here` — запущены из папки установки, `dev` — из target\.
fn on_start(here: bool, dev: bool, installed: Option<&str>, ours: &str) -> Start {
    match installed {
        _ if here || dev => Start::Here,
        Some(v) if rustyram::update::is_newer(v, ours) => Start::RunInstalled,
        v => Start::Install { first: v.is_none() },
    }
}

/// Запущена копия не из папки установки (скачали, старая установка в профиле): просит UAC и ставит
/// себя в Program Files, убирает старую установку и перезапускается оттуда. true — этой копии выйти.
pub fn take_over() -> bool {
    let installed = if installed_exe().exists() { registered_version() } else { None };
    match on_start(is_installed(), is_dev_build(), installed.as_deref(), env!("CARGO_PKG_VERSION")) {
        Start::Here => false,
        Start::RunInstalled => { cleanup_legacy(); launch(&installed_exe(), "").is_ok() }
        // от установки этой версии уже отказались — работаем отсюда, кнопка есть в настройках
        Start::Install { .. } if rustyram::settings::Settings::load().install_declined == env!("CARGO_PKG_VERSION") => false,
        Start::Install { first } => {
            crate::tray::ask_running_to_quit();
            match install_elevated().and_then(|exe| launch(&exe, if first { SETTINGS_ARG } else { "" })) {
                Ok(()) => true,
                Err(e) if e == NO_UAC => {
                    let mut s = rustyram::settings::Settings::load();
                    s.install_declined = env!("CARGO_PKG_VERSION").into();
                    let _ = s.save();
                    false
                }
                Err(e) => { message(&format!("Не удалось установить RustyRAM: {e}\n\nПрограмма продолжит работать из этой папки."), MB_OK | MB_ICONINFORMATION); false }
            }
        }
    }
}

/// Себя же с `--install` через UAC; удалось — убрать старую установку из профиля. Возвращает путь к копии.
pub fn install_elevated() -> Result<PathBuf, String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    match winsys::run_elevated(&me, INSTALL_ARG) {
        Some(0) => { cleanup_legacy(); Ok(installed_exe()) }
        None => Err(NO_UAC.into()),
        Some(_) => Err("подробности — в журнале службы".into()),
    }
}

/// В окне UAC ответили «Нет»: это выбор человека, а не ошибка.
pub const NO_UAC: &str = "Windows не получила подтверждения";

/// Новые байты exe — на место установленного. Занятый exe (работает служба или старая копия)
/// перезаписать нельзя, но можно переименовать: этим и пользуется `update::swap_in`.
fn put_exe(bytes: &[u8]) -> Result<(), String> {
    let target = installed_exe();
    std::fs::create_dir_all(install_dir()).map_err(|e| format!("{}: {e}", install_dir().display()))?;
    if target.exists() { rustyram::update::swap_in(&target, bytes) } else { std::fs::write(&target, bytes).map_err(|e| format!("{}: {e}", target.display())) }
}

/// `--install`, уже с правами: копия себя в Program Files, служба — на новый exe, ярлыки, запись в «Приложения».
pub fn install_system() -> Result<(), String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    if !same(&me, &installed_exe()) {
        put_exe(&std::fs::read(&me).map_err(|e| format!("{}: {e}", me.display()))?)?;
    }
    after_new_exe()
}

/// `--update`, уже с правами: скачать последний релиз, сверить SHA-256 от GitHub и поставить.
/// Скачивает и проверяет сама установленная копия, а не программа пользователя: ей подсунуть нечего.
pub fn update_system() -> Result<(), String> {
    use rustyram::update;
    let rel = update::latest()?.ok_or("релизов нет")?;
    if !update::is_newer(&rel.version, env!("CARGO_PKG_VERSION")) { return Ok(()); }
    let (url, digest) = (rel.exe_url.ok_or("в релизе нет exe")?, rel.digest.ok_or("у exe нет SHA-256")?);
    let bytes = update::https_get(&url, |_, _| {})?;
    update::verify(&bytes, &digest)?;
    put_exe(&bytes)?;
    // службу, ярлыки и «Приложения» регистрирует уже новая версия: у этой (старой) свой номер версии и свой код.
    // Права у неё наши — она запускается от этого же процесса с правами администратора.
    let st = Command::new(installed_exe()).arg(INSTALL_ARG).status().map_err(|e| format!("новая версия не запустилась: {e}"))?;
    if st.success() { Ok(()) } else { Err(format!("новая версия не зарегистрировалась: {st}")) }
}

/// Exe обновился: служба — на новый, ярлыки и «Приложения» — с новой версией, задача «без UAC» — на Program Files.
fn after_new_exe() -> Result<(), String> {
    let exe = installed_exe();
    restart_if_running()?;
    shortcuts(&exe)?;
    register_uninstall();
    if rustyram::admintask::exists() { rustyram::admintask::create()?; }
    refresh_icons(&exe);
    Ok(())
}

/// Windows показывает старый значок из своего кэша («Пуск», панель задач): закреплённый ярлык
/// перезаписываем (удалённый — открепится), `ie4uinit -show` просит перечитать значки.
fn refresh_icons(exe: &Path) {
    let pinned = winsys::known_folder_roaming_appdata().join(r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar\RustyRAM.lnk");
    if pinned.exists() { let _ = shortcut(&pinned, exe, "", "RustyRAM — очистка памяти"); }
    let _ = Command::new("ie4uinit.exe").arg("-show").creation_flags(CREATE_NO_WINDOW).spawn();
}

fn shortcuts(target: &Path) -> Result<(), String> {
    std::fs::create_dir_all(rusty_inc()).map_err(|e| e.to_string())?;
    // удаляем и создаём заново: перезапись того же .lnk «Пуск» может не заметить
    let _ = std::fs::remove_file(shortcut_path());
    let _ = std::fs::remove_file(uninstall_shortcut_path());
    shortcut(&shortcut_path(), target, "", "RustyRAM — очистка памяти")?;
    shortcut(&uninstall_shortcut_path(), target, UNINSTALL_ARG, "Удалить RustyRAM")
}

/// Запись в «Параметры → Приложения» (и «Удалить» в контекстном меню ярлыка в «Пуске»).
fn register_uninstall() {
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

/// Убрать установку до 0.1.7 из профиля: ярлыки, запись в «Приложениях», папку. Права не нужны.
/// Зовётся и при каждом старте установленной копии: дочищает, если в прошлый раз папка была занята.
pub fn cleanup_legacy() {
    let _ = std::fs::remove_file(legacy_rusty_inc().join("RustyRAM.lnk"));
    let _ = std::fs::remove_file(legacy_rusty_inc().join("Удалить RustyRAM.lnk"));
    let _ = std::fs::remove_dir(legacy_rusty_inc()); // только если там больше нет моих программ
    reg_delete(HKEY_CURRENT_USER);
    let dir = legacy_dir();
    if !dir.exists() { return; }
    // запущены оттуда — exe занят, пока не выйдем
    if std::env::current_exe().is_ok_and(|e| e.starts_with(&dir)) { remove_dir_later(&dir) } else { let _ = std::fs::remove_dir_all(&dir); }
}

/// Рабочая папка — папка exe: унаследованная от старой копии держала бы её папку, и та не удалилась бы.
pub fn launch(exe: &Path, arg: &str) -> Result<(), String> {
    let mut c = Command::new(exe);
    if let Some(dir) = exe.parent() { c.current_dir(dir); }
    if !arg.is_empty() { c.arg(arg); }
    c.spawn().map(drop).map_err(|e| e.to_string())
}

fn message(text: &str, flags: u32) -> i32 {
    let (t, c) = (wide(text), wide("RustyRAM"));
    // SAFETY: строки с NUL, окна-владельца нет
    unsafe { MessageBoxW(std::ptr::null_mut(), t.as_ptr(), c.as_ptr(), flags) }
}

/// `RustyRAM.exe --uninstall`: спросить, закрыть работающую копию, убрать свои настройки и автозапуск,
/// а через UAC — службу, задачу, ярлыки и папку в Program Files.
pub fn uninstall() {
    let svc = if rustyram::service::install::is_installed() { "\n\nСлужба RustyRAM удалится вместе с программой." } else { "" };
    if message(&format!("Удалить RustyRAM?{svc}"), MB_YESNO | MB_ICONQUESTION) != IDYES { return; }
    let Ok(me) = std::env::current_exe() else { return };
    if winsys::run_elevated(&me, UNINSTALL_SYSTEM_ARG) != Some(0) {
        message("RustyRAM не удалён: нужны права администратора.", MB_OK | MB_ICONINFORMATION);
        return;
    }
    crate::tray::ask_running_to_quit();
    let _ = winsys::set_autostart(false);
    if let Some(d) = rustyram::settings::Settings::path().parent() { let _ = std::fs::remove_dir_all(d); }
    cleanup_legacy();
    message("RustyRAM удалён.", MB_OK | MB_ICONINFORMATION);
}

/// `--uninstall-system`, уже с правами. Папку Program Files cmd удалит после выхода всех копий.
pub fn uninstall_system() -> Result<(), String> {
    use rustyram::service::install as svc;
    svc::uninstall_service()?;
    rustyram::admintask::delete()?;
    let _ = std::fs::remove_file(shortcut_path());
    let _ = std::fs::remove_file(uninstall_shortcut_path());
    let _ = std::fs::remove_dir(rusty_inc());
    reg_delete(HKEY_LOCAL_MACHINE);
    remove_dir_later(&install_dir());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_decision() {
        // из папки установки и сборки разработчика — работаем как есть
        assert_eq!(on_start(true, false, Some("0.1.0"), "0.1.0"), Start::Here);
        assert_eq!(on_start(false, true, None, "0.1.0"), Start::Here);
        // скачанная копия (или старая установка в профиле): нет установки — ставим, первый раз с окном настроек
        assert_eq!(on_start(false, false, None, "0.1.0"), Start::Install { first: true });
        // та же или новее — ставим поверх (пересобранная 0.1.0 тоже обновляет)
        assert_eq!(on_start(false, false, Some("0.1.0"), "0.1.0"), Start::Install { first: false });
        assert_eq!(on_start(false, false, Some("0.1.0"), "0.2.0"), Start::Install { first: false });
        // старая скачанная копия не откатывает установленную — запускаем ту
        assert_eq!(on_start(false, false, Some("0.3.0"), "0.2.0"), Start::RunInstalled);
    }

    #[test]
    fn quotes_for_powershell() { assert_eq!(ps_quote(r"C:\Users\O'Neil\a.lnk"), r"'C:\Users\O''Neil\a.lnk'"); }

    #[test]
    fn shortcuts_for_all_users() {
        assert!(shortcut_path().ends_with(r"Programs\Rusty Inc\RustyRAM.lnk"), "{}", shortcut_path().display());
        assert!(uninstall_shortcut_path().ends_with(r"Programs\Rusty Inc\Удалить RustyRAM.lnk"));
        assert!(shortcut_path().starts_with(winsys::known_folder_program_data()), "общий «Пуск» лежит в ProgramData: {}", shortcut_path().display());
    }

    #[test]
    fn installs_into_program_files() {
        assert!(installed_exe().starts_with(winsys::known_folder_program_files()), "{}", installed_exe().display());
        assert!(installed_exe().ends_with(r"RustyRAM\RustyRAM.exe"));
        assert!(legacy_dir().ends_with(r"AppData\Local\Programs\RustyRAM"), "{}", legacy_dir().display());
    }

    #[test]
    fn uninstall_string_quoted() {
        assert_eq!(uninstall_command(Path::new(r"C:\a b\RustyRAM.exe")), r#""C:\a b\RustyRAM.exe" --uninstall"#);
    }
}
