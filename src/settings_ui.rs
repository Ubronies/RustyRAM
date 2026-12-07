//! Окно настроек: Обзор, Процессы, Очистка, Автоочистка, Служба, О программе. Всё применяется сразу.
//! Окно живёт, только пока открыто: закрыли — уничтожаем и отдаём память системе, как поп-ап.
use crate::app::{self, Shared};
use crate::{AreaRow, Cfg, ProcItem, SettingsWindow, Theme};
use rustyram::ipc::{Request, Response};
use rustyram::settings::{Areas, Auto, Preset, ServiceConfig};
use rustyram::svc_client::{Conn, TIMEOUT};
use rustyram::{clean, mem, procs, trayicon, update, winsys};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::cell::RefCell;

/// Разделы по порядку меню; номер — страница в settings.slint.
#[allow(dead_code)] // пока программа открывает только «Обзор»; остальные — для ссылок из поп-апа и уведомлений
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Section { Overview, Processes, Cleaning, Auto, Service, About }

/// Области очистки: ключ, название, что это и чем грозит.
const AREAS: [(&str, &str, &str); 8] = [
    ("own_ws", "Ваши программы", "Сжать рабочие наборы ваших программ: неиспользуемое уйдёт в кэш или файл подкачки. Работает без прав администратора."),
    ("all_ws", "Все программы", "То же для программ всех пользователей и служб Windows."),
    ("file_cache", "Системный файловый кэш", "Файлы, которые недавно читали или писали. После сброса первые открытия файлов будут медленнее."),
    ("modified", "Изменённые страницы", "Дописать на диск изменения, которые ждут записи, и освободить эту память."),
    ("standby", "Список ожидания", "Кэш недавно прочитанных файлов и программ. После сброса программы первое время открываются медленнее."),
    ("standby_low", "Список ожидания с низким приоритетом", "Самая малоценная часть кэша: её сброс почти не замедляет работу."),
    ("registry", "Кэш реестра", "Сжать данные реестра в памяти."),
    ("combine", "Объединение одинаковых страниц", "Найти одинаковые страницы памяти и хранить одну копию. Занимает несколько секунд."),
];

fn slot(a: &mut Areas, i: usize) -> &mut bool {
    match i {
        0 => &mut a.own_ws, 1 => &mut a.all_ws, 2 => &mut a.file_cache, 3 => &mut a.modified,
        4 => &mut a.standby, 5 => &mut a.standby_low, 6 => &mut a.registry, _ => &mut a.combine,
    }
}

/// Строка области очистки для «Очистки».
#[derive(Debug, Clone, PartialEq)]
pub struct Row { pub key: &'static str, pub checked: bool, pub enabled: bool, pub hint: &'static str }

/// Свои программы чистятся всегда; остальное — только через службу и только администратором.
pub fn area_rows(mut areas: Areas, service_ok: bool, admin: bool) -> Vec<Row> {
    AREAS.iter().enumerate().map(|(i, (key, ..))| {
        let hint = if i == 0 { "" } else if !service_ok { "Нужна служба" } else if !admin { "Только для администратора" } else { "" };
        Row { key, checked: *slot(&mut areas, i), enabled: hint.is_empty(), hint }
    }).collect()
}

fn preset_index(a: &Areas) -> i32 { match a.preset() { Preset::Quick => 0, Preset::Deep => 1, Preset::Custom => 2 } }

thread_local! {
    static WIN: RefCell<Option<SettingsWindow>> = const { RefCell::new(None) };
    /// Служба: (состояние, служба считает нас админом) — как в поп-апе.
    static SVC: std::cell::Cell<(i32, bool)> = const { std::cell::Cell::new((0, false)) };
    /// найденное обновление: с exe и SHA-256 из GitHub — иначе не предлагаем
    static PENDING: RefCell<Option<update::Release>> = const { RefCell::new(None) };
    static UPDATE_STATUS: RefCell<String> = const { RefCell::new(String::new()) };
}

fn win() -> Option<SettingsWindow> { WIN.with(|w| w.borrow().as_ref().map(|w| w.clone_strong())) }

/// Тёмный заголовок окна и подложка Mica (Windows 11; на 10 атрибутов нет — false).
fn chrome(w: &slint::Window, dark: bool) -> bool {
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
    let h = crate::popup::hwnd_of(w);
    if h == 0 { return false; }
    let (dark, mica) = (dark as i32, 2i32);
    // SAFETY: hwnd живой; DWMWA_USE_IMMERSIVE_DARK_MODE = 20, DWMWA_SYSTEMBACKDROP_TYPE = 38 (2 — Mica), значения по 4 байта
    unsafe {
        DwmSetWindowAttribute(h as _, 20, (&dark as *const i32).cast(), 4);
        DwmSetWindowAttribute(h as _, 38, (&mica as *const i32).cast(), 4) == 0
    }
}

pub fn open(app: &Shared, section: Section) {
    let w = match win() {
        Some(w) => w,
        None => {
            let Ok(w) = SettingsWindow::new() else { return };
            wire(app, &w);
            WIN.with(|c| *c.borrow_mut() = Some(w.clone_strong()));
            SVC.with(|s| s.set((0, false)));
            w
        }
    };
    let dark = winsys::system_dark();
    w.global::<Theme>().set_dark(dark);
    w.global::<Theme>().set_win10(winsys::is_win10());
    w.set_page(section as i32);
    fill(app, &w);
    check_service();
    let _ = w.show();
    w.set_mica(chrome(w.window(), dark));
    let _ = w.window().set_minimized(false);
    // SAFETY: своё окно; право на передний план даёт клик по трею
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::SetForegroundWindow(crate::popup::hwnd_of(w.window()) as _) };
}

fn close() {
    let Some(w) = WIN.with(|w| w.borrow_mut().take()) else { return };
    let _ = w.hide();
    drop(w);
    crate::popup::trim_self_later();
}

/// Колбэки окна. Каждый берёт `App` из `APP`, чтобы окно не держало его сильной ссылкой.
fn wire(app: &Shared, w: &SettingsWindow) {
    let with_app = |f: fn(&Shared)| move || app::APP.with(|a| if let Some(a) = a.borrow().as_ref() { f(a) });
    w.window().on_close_requested(|| {
        // уничтожать окно изнутри его же обработчика нельзя — следующим кругом цикла событий
        slint::Timer::single_shot(std::time::Duration::ZERO, close);
        slint::CloseRequestResponse::HideWindow
    });
    let a = app.clone();
    w.on_page_changed(move |_| { if let Some(w) = win() { fill(&a, &w); } });
    let cfg = w.global::<Cfg>();
    cfg.on_trim(|pid| {
        clean::trim_pid(pid as u32);
        app::APP.with(|a| if let Some(a) = a.borrow().as_ref() { refresh(a) });
    });
    cfg.on_clean_now(with_app(app::start_clean));
    cfg.on_set_preset(|i| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() {
        a.borrow_mut().settings.areas = if i == 0 { Areas::quick() } else { Areas::deep() };
        save_and_fill(a);
    }));
    cfg.on_toggle_area(|i| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() {
        { let mut s = a.borrow_mut(); let v = slot(&mut s.settings.areas, i as usize); *v = !*v; }
        save_and_fill(a);
    }));
    cfg.on_changed(with_app(read_back));
    cfg.on_svc_changed(send_service_config);
    cfg.on_install(|| elevated("--install-service"));
    cfg.on_uninstall(|| elevated("--uninstall-service"));
    cfg.on_open_log(|| {
        let p = rustyram::service::install::log_path();
        let _ = std::process::Command::new("explorer").arg(format!("/select,{}", p.display())).spawn();
    });
    cfg.on_open_url(|u| { let _ = std::process::Command::new("explorer").arg(u.as_str()).spawn(); });
    cfg.on_check_updates(check_updates);
    cfg.on_apply_update(apply_update);
    cfg.on_install_start(app::install_to_start);
}

fn save_and_fill(app: &Shared) {
    let _ = app.borrow().settings.save();
    if let Some(w) = win() { fill(app, &w); }
    crate::popup::refresh(app);
}

/// Всё из настроек — в окно.
fn fill(app: &Shared, w: &SettingsWindow) {
    let cfg = w.global::<Cfg>();
    let s = app.borrow().settings.clone();
    cfg.set_version(env!("CARGO_PKG_VERSION").into());
    let (svc, admin) = SVC.with(|c| c.get());
    cfg.set_svc(svc);
    cfg.set_admin(admin);
    cfg.set_preset(preset_index(&s.areas));
    let rows: Vec<AreaRow> = area_rows(s.areas, svc == 1, admin).iter().zip(AREAS).map(|(r, (_, title, text))| AreaRow {
        title: title.into(), text: text.into(), checked: r.checked, enabled: r.enabled, hint: r.hint.into(),
    }).collect();
    cfg.set_areas(ModelRc::new(VecModel::from(rows)));
    cfg.set_auto_on(s.auto.enabled);
    cfg.set_threshold(s.auto.threshold_pct as f32);
    cfg.set_cooldown(s.auto.cooldown_min as f32);
    cfg.set_every(s.auto.every_min as f32);
    cfg.set_fullscreen(s.pause_in_fullscreen);
    cfg.set_hotkey(s.hotkey.as_str().into());
    cfg.set_notify(s.notify);
    cfg.set_autostart(s.autostart);
    cfg.set_svc_log(rustyram::service::install::log_path().display().to_string().into());
    cfg.set_can_install(!crate::install::is_installed() && !crate::install::is_dev_build());
    cfg.set_update_status(UPDATE_STATUS.with(|u| u.borrow().clone()).into());
    cfg.set_update_ready(PENDING.with(|p| p.borrow().as_ref().map(|r| r.version.clone()).unwrap_or_default()).into());
    refresh(app);
}

/// Живые цифры: раз в тик трея, пока окно открыто.
pub fn refresh(app: &Shared) {
    let Some(w) = win() else { return };
    let cfg = w.global::<Cfg>();
    let st = mem::status();
    let a = app.borrow();
    let share = |a: u64, b: u64| if b == 0 { 0.0 } else { a as f32 / b as f32 };
    cfg.set_ram(share(st.used(), st.total));
    cfg.set_ram_text(format!("{} из {} ГБ", trayicon::gb(st.used()), trayicon::gb(st.total)).into());
    cfg.set_commit(share(st.commit, st.commit_limit));
    cfg.set_commit_text(format!("{} из {} ГБ", trayicon::gb(st.commit), trayicon::gb(st.commit_limit)).into());
    cfg.set_cache_text(format!("{} ГБ", trayicon::gb(st.cache)).into());
    let mb = a.settings.freed_total_mb;
    cfg.set_freed_text(if mb >= 10 * 1024 { format!("{} ГБ", mb / 1024) } else { format!("{mb} МБ") }.into());
    cfg.set_busy(a.busy);
    if w.get_page() == Section::Processes as i32 {
        let items: Vec<ProcItem> = procs::top(&procs::own(), 30).into_iter().map(|p| ProcItem {
            pid: p.pid as i32,
            leak: a.leaks.contains(&p.pid),
            name: p.name.strip_suffix(".exe").unwrap_or(&p.name).into(),
            mb: crate::popup::fmt_mb(p.private).into(),
        }).collect();
        cfg.set_procs(ModelRc::new(VecModel::from(items)));
    }
}

/// Итог очистки — под «Всего освобождено».
pub fn cleaned(text: String) {
    if let Some(w) = win() { w.global::<Cfg>().set_clean_note(text.into()); }
}

/// Окно → настройки: прочитать, проверить, сохранить, применить.
fn read_back(app: &Shared) {
    let Some(w) = win() else { return };
    let cfg = w.global::<Cfg>();
    let hotkey = cfg.get_hotkey().trim().to_string();
    {
        let mut a = app.borrow_mut();
        let s = &mut a.settings;
        s.auto = Auto {
            enabled: cfg.get_auto_on(),
            threshold_pct: cfg.get_threshold().round() as u8,
            cooldown_min: cfg.get_cooldown().round() as u32,
            every_min: cfg.get_every().round() as u32,
        };
        s.pause_in_fullscreen = cfg.get_fullscreen();
        s.notify = cfg.get_notify();
        if s.autostart != cfg.get_autostart() {
            s.autostart = cfg.get_autostart();
            let _ = winsys::set_autostart(s.autostart);
        }
        s.hotkey = hotkey;
        let clamped = s.clone().clamped();
        *s = clamped;
        a.apply_auto();
    }
    cfg.set_hotkey_error(app::apply_hotkey(app).into());
    save_and_fill(app);
}

/// Служба: состояние и (если работает) её настройки — в фоне.
fn check_service() {
    std::thread::spawn(|| {
        let (svc, admin) = app::service_state();
        let cfg = if svc == 1 {
            Conn::open(TIMEOUT).ok().and_then(|mut c| match c.call(Request::GetConfig) { Ok(Response::Config { cfg }) => Some(cfg), _ => None })
        } else { None };
        let _ = slint::invoke_from_event_loop(move || {
            SVC.with(|c| c.set((svc, admin)));
            let Some(w) = win() else { return };
            let c = w.global::<Cfg>();
            c.set_svc_cfg_loaded(cfg.is_some());
            if let Some(cfg) = cfg {
                c.set_svc_auto_on(cfg.auto.enabled);
                c.set_svc_threshold(cfg.auto.threshold_pct as f32);
                c.set_svc_cooldown(cfg.auto.cooldown_min as f32);
                c.set_svc_every(cfg.auto.every_min as f32);
                c.set_svc_preset(preset_index(&cfg.areas));
            }
            app::APP.with(|a| if let Some(a) = a.borrow().as_ref() { fill(a, &w) });
        });
    });
}

/// Администратор поменял настройки службы — отправить ей (в фоне), ответ — строкой.
fn send_service_config() {
    let Some(w) = win() else { return };
    let c = w.global::<Cfg>();
    let cfg = ServiceConfig {
        areas: if c.get_svc_preset() == 1 { Areas::deep() } else { Areas::quick() },
        auto: Auto {
            enabled: c.get_svc_auto_on(),
            threshold_pct: c.get_svc_threshold().round() as u8,
            cooldown_min: c.get_svc_cooldown().round() as u32,
            every_min: c.get_svc_every().round() as u32,
        },
    };
    std::thread::spawn(move || {
        let r = Conn::open(TIMEOUT).map_err(|e| format!("{e:?}")).and_then(|mut c| c.call(Request::SetConfig { cfg }).map_err(|e| format!("{e:?}")));
        let note = match r {
            Ok(Response::Ok) => String::new(),
            Ok(Response::Denied { why }) => why,
            Ok(r) => format!("Служба ответила: {r:?}"),
            Err(e) => format!("Служба не ответила: {e}"),
        };
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(w) = win() { w.global::<Cfg>().set_svc_note(note.into()); }
        });
    });
}

/// Установить/удалить службу: себя же с ключом через UAC, потом — спросить службу заново.
fn elevated(arg: &'static str) {
    if let Some(w) = win() { w.global::<Cfg>().set_svc(5); w.global::<Cfg>().set_svc_note("".into()); }
    std::thread::spawn(move || {
        let r = std::env::current_exe().ok().and_then(|exe| winsys::run_elevated(&exe, arg));
        let _ = slint::invoke_from_event_loop(move || {
            let note = match r {
                Some(0) => "",
                None => "Отменено",
                Some(_) => "Не получилось — подробности в журнале службы",
            };
            if let Some(w) = win() { w.global::<Cfg>().set_svc_note(note.into()); }
            check_service();
        });
    });
}

/// Итог проверки обновлений: строкой в «О программе» (и запомнить — окно могут открыть позже).
fn set_update(text: String, busy: bool) {
    UPDATE_STATUS.with(|u| *u.borrow_mut() = text.clone());
    let Some(w) = win() else { return };
    let c = w.global::<Cfg>();
    c.set_update_busy(busy);
    c.set_update_status(text.into());
    c.set_update_ready(PENDING.with(|p| p.borrow().as_ref().map(|r| r.version.clone()).unwrap_or_default()).into());
}

/// Новая версия годится, только если у exe есть SHA-256 от GitHub: без него не проверить, что скачали.
fn offer(r: update::Release) -> String {
    let v = r.version.clone();
    if r.exe_url.is_some() && r.digest.is_some() {
        PENDING.with(|p| *p.borrow_mut() = Some(r));
        format!("Вышла версия {v}")
    } else {
        format!("Вышла версия {v}, но в релизе нет проверяемого exe — скачайте её со страницы GitHub")
    }
}

/// Кнопка «Проверить обновления» (и пункт трея).
pub fn check_updates() {
    set_update("Проверяю обновления…".into(), true);
    std::thread::spawn(|| {
        let r = update::latest();
        let _ = slint::invoke_from_event_loop(move || {
            let text = match r {
                Ok(Some(r)) if update::is_newer(&r.version, env!("CARGO_PKG_VERSION")) => offer(r),
                Ok(_) => format!("У вас последняя версия ({})", env!("CARGO_PKG_VERSION")),
                Err(e) => format!("Не удалось проверить: {e}"),
            };
            set_update(text, false);
        });
    });
}

/// Тихо через минуту после старта: нашлось — одно уведомление, ошибки сети молча.
pub fn check_updates_quietly() {
    slint::Timer::single_shot(std::time::Duration::from_secs(60), || {
        std::thread::spawn(|| {
            let Ok(Some(r)) = update::latest() else { return };
            if !update::is_newer(&r.version, env!("CARGO_PKG_VERSION")) { return; }
            let _ = slint::invoke_from_event_loop(move || {
                let v = r.version.clone();
                let text = offer(r);
                set_update(text, false);
                crate::tray::toast(&format!("Вышла RustyRAM {v}"), "Обновить можно в настройках, «О программе»");
            });
        });
    });
}

/// «Обновить до …»: скачать, сверить SHA-256, подменить exe, запустить новую копию и уйти.
fn apply_update() {
    let Some(rel) = PENDING.with(|p| p.borrow().clone()) else { return };
    set_update("Скачиваю обновление…".into(), true);
    std::thread::spawn(move || {
        let r = (|| -> Result<std::path::PathBuf, String> {
            let (url, digest) = (rel.exe_url.ok_or("нет exe")?, rel.digest.ok_or("нет SHA-256")?);
            let bytes = update::https_get(&url, |_, _| {})?;
            update::verify(&bytes, &digest)?;
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            update::swap_in(&exe, &bytes)?;
            Ok(exe)
        })();
        let _ = slint::invoke_from_event_loop(move || match r {
            Ok(exe) => {
                // мьютекс отпускаем заранее, иначе новая копия решит, что она вторая
                crate::tray::release();
                match crate::install::launch(&exe, crate::install::SETTINGS_ARG) {
                    Ok(()) => crate::tray::exit_now(),
                    Err(e) => set_update(format!("Обновилось, но не запустилось: {e}. Запустите RustyRAM заново."), false),
                }
            }
            Err(e) => set_update(format!("Не обновилось: {e}"), false),
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Все разделы рисуются в обеих темах; кадры — в target/settings-*.bmp.
    #[test]
    fn pages_render() {
        crate::test_ui::init();
        for dark in [false, true] {
            let w = SettingsWindow::new().unwrap();
            w.global::<Theme>().set_dark(dark);
            w.window().set_size(slint::PhysicalSize::new(880, 640));
            let c = w.global::<Cfg>();
            c.set_version("0.1.0".into());
            c.set_ram(0.63); c.set_ram_text("10,1 из 16 ГБ".into());
            c.set_commit(0.45); c.set_commit_text("14,2 из 31,5 ГБ".into());
            c.set_cache_text("4,3 ГБ".into()); c.set_freed_text("2 345 МБ".into());
            c.set_procs(ModelRc::new(VecModel::from(vec![
                ProcItem { pid: 1, name: "firefox".into(), mb: "2 345 МБ".into(), leak: true },
                ProcItem { pid: 2, name: "Telegram".into(), mb: "812 МБ".into(), leak: false },
            ])));
            let rows: Vec<AreaRow> = area_rows(Areas::quick(), false, false).iter().zip(AREAS)
                .map(|(r, (_, t, x))| AreaRow { title: t.into(), text: x.into(), checked: r.checked, enabled: r.enabled, hint: r.hint.into() }).collect();
            c.set_areas(ModelRc::new(VecModel::from(rows)));
            c.set_auto_on(true); c.set_threshold(90.0); c.set_cooldown(5.0); c.set_every(30.0); c.set_hotkey("Ctrl+F1".into());
            c.set_svc(2); c.set_svc_log(r"C:\ProgramData\RustyRAM\service.log".into());
            w.show().unwrap();
            for page in 0..6 {
                w.set_page(page);
                let px = crate::test_ui::render(880, 640);
                let bg = px[10];
                assert!(px.iter().filter(|p| **p != bg).count() > 5000, "страница {page} почти пустая");
                crate::test_ui::save_bmp(&format!("{}/target/settings-{page}-{}.bmp", env!("CARGO_MANIFEST_DIR"), if dark { "dark" } else { "light" }), 880, 640, &px);
            }
        }
    }

    #[test]
    fn area_rows_hints() {
        let a = Areas::deep();
        let find = |rows: &[Row], k: &str| rows.iter().find(|r| r.key == k).cloned().unwrap();
        let no_svc = area_rows(a, false, true);
        assert_eq!(no_svc.len(), 8);
        assert_eq!(find(&no_svc, "standby"), Row { key: "standby", checked: true, enabled: false, hint: "Нужна служба" });
        assert!(find(&no_svc, "own_ws").enabled);
        let user = area_rows(a, true, false);
        assert_eq!(find(&user, "standby").hint, "Только для администратора");
        assert!(!find(&user, "standby").enabled);
        assert!(find(&user, "own_ws").enabled);
        let admin = area_rows(Areas::quick(), true, true);
        assert_eq!(admin.len(), AREAS.len());
        assert_eq!(find(&admin, "standby"), Row { key: "standby", checked: false, enabled: true, hint: "" });
    }
}
