//! Программа в трее: значок с процентом, очистка по кнопке, автоочистка без службы.
use crate::frame;
use crate::tray::{self, TrayCmd};
use rustyram::ipc::{Request, Response};
use rustyram::settings::{Areas, Settings};
use rustyram::svc_client::{Conn, SvcErr, TIMEOUT};
use rustyram::history::Ring;
use rustyram::leak::Tracker;
use rustyram::auto::Scheduler;
use rustyram::service::server::now_s;
use rustyram::{fullscreen, hotkey};
use crate::install;
use crate::window;
use crate::Page;
use std::collections::{HashMap, HashSet};
use std::time::Instant;
use rustyram::{applog, clean, mem, trayicon};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

const MB: u64 = 1024 * 1024;

/// Итог очистки. `was` — сколько было занято до неё; `done` — хоть что-то почистили (без службы и прав
/// кэш Windows не чистится, и «освобождённое» было бы случайным колебанием).
pub struct Cleaned { pub was: u64, pub freed: u64, pub failed: Vec<String>, pub note: Option<&'static str>, pub done: bool }

/// Очистить по галочкам: системное — через службу, если она есть и мы админ; свои процессы — сами.
/// Блокирует: звать из фонового потока.
pub fn clean_now(areas: Areas, exclude: &[String]) -> Cleaned {
    let before = mem::status();
    let own = areas.own_ws || areas.all_ws;
    let mut failed = vec![];
    let mut note = None;
    let mut done = own;
    if !own && !areas.needs_service() { note = Some("Ничего не отмечено: выберите, что чистить"); }
    if areas.needs_service() {
        match Conn::open(TIMEOUT) {
            Ok(mut c) if c.is_admin() => match c.clean(areas) {
                Ok(Response::Cleaned { failed: f, .. }) => { failed = f; done = true; }
                r => { applog::log(&format!("очистка: служба ответила {r:?}")); note = Some("Служба не ответила, кэш Windows не очищен"); }
            },
            // службы нет (или она нам не доверяет), а права есть — чистим всё сами
            _ if rustyram::winsys::is_elevated() => { failed = clean::system(areas, exclude).failed.into_iter().map(String::from).collect(); done = true; }
            // свои программы очистились, а про кэш написано в окне заранее: это не сбой
            Ok(_) | Err(SvcErr::NotInstalled) if own => {}
            Ok(_) => note = Some("Кэш Windows служба чистит сама, вручную это может только администратор"),
            Err(SvcErr::Outdated { .. }) => note = Some("Служба устарела, кэш Windows не очищен"),
            Err(SvcErr::Newer { .. }) => note = Some("Служба новее программы, кэш Windows не очищен"),
            Err(_) => note = Some("Без службы кэш Windows не очистить"),
        }
    }
    if own { clean::own_processes(exclude); }
    let freed = if done { mem::status().avail.saturating_sub(before.avail) } else { 0 };
    Cleaned { was: before.used(), freed, failed, note, done }
}

/// Служба для экрана: (0 — проверяю, 1 — работает, 2 — не установлена, 3 — устарела, 4 — не отвечает,
/// 6 — новее программы, 7 — остановлена; служба считает нас админом).
/// Блокирует до 2 с: звать из фонового потока.
pub fn service_state() -> (i32, bool) {
    let r = Conn::open(TIMEOUT).map(|c| (c.version().to_string(), c.is_admin()));
    let installed = r == Err(SvcErr::NotInstalled) && rustyram::service::install::is_installed();
    state_of(r, env!("CARGO_PKG_VERSION"), installed)
}

/// Служба старше программы (или со старым протоколом) — 3: её пора обновить вместе с программой.
/// Канала нет, но служба зарегистрирована (`installed`) — 7: остановлена или упала.
fn state_of(r: Result<(String, bool), SvcErr>, ours: &str, installed: bool) -> (i32, bool) {
    match r {
        Ok((v, admin)) if rustyram::update::is_newer(ours, &v) => (3, admin),
        Ok((_, admin)) => (1, admin),
        Err(SvcErr::NotInstalled) if installed => (7, false),
        Err(SvcErr::NotInstalled) => (2, false),
        Err(SvcErr::Outdated { .. }) => (3, false),
        Err(SvcErr::Newer { .. }) => (6, false),
        Err(_) => (4, false),
    }
}

/// Метка «после перезапуска открыть настройки» — задаче планировщика аргументов не передать.
fn reopen_marker() -> std::path::PathBuf { Settings::path().with_file_name("reopen-settings") }

/// Перезапуститься с правами администратора: через задачу без UAC, если она есть, иначе — окно UAC.
pub fn restart_elevated() {
    let Ok(exe) = std::env::current_exe() else { return };
    let _ = std::fs::write(reopen_marker(), "");
    let task = app_settings().admin_start;
    window::app_wait(1, "");
    std::thread::spawn(move || {
        let ok = (task && rustyram::admintask::run()) || rustyram::winsys::start_elevated(&exe, "--after");
        let _ = slint::invoke_from_event_loop(move || {
            if ok { tray::exit_now() }
            let _ = std::fs::remove_file(reopen_marker());
            window::app_wait(0, install::NO_UAC);
        });
    });
}

fn app_settings() -> Settings { APP.with(|a| a.borrow().as_ref().map(|a| a.borrow().settings.clone())).unwrap_or_default() }

/// Создать или удалить задачу «без UAC» (`--admin-task on|off`, уже с правами).
pub fn set_admin_task(on: bool) -> Result<(), String> {
    let r = if on { rustyram::admintask::create() } else { rustyram::admintask::delete() };
    if let Err(e) = &r { applog::log(&format!("задача «без UAC»: {e}")); }
    r
}

/// Переключатель «без UAC» из настроек: с правами — сразу, без них — через UAC. Итог — в настройки.
pub fn toggle_admin_start(app: &Shared, on: bool) {
    if rustyram::winsys::is_elevated() { return admin_start_done(app, on, set_admin_task(on).is_ok()); }
    window::app_wait(2, "");
    std::thread::spawn(move || {
        let arg = if on { "--admin-task on" } else { "--admin-task off" };
        let ok = std::env::current_exe().ok().and_then(|exe| rustyram::winsys::run_elevated(&exe, arg)) == Some(0);
        let _ = slint::invoke_from_event_loop(move || APP.with(|s| if let Some(app) = s.borrow().as_ref() { admin_start_done(app, on, ok) }));
    });
}

fn admin_start_done(app: &Shared, on: bool, ok: bool) {
    if ok { app.borrow_mut().settings.admin_start = on; }
    window::app_wait(0, if ok { "" } else { install::NO_UAC });
    // не вышло — переключатель вернётся как был
    window::save_and_fill(app);
}

/// Что чистит автоочистка самой программы. Служба работает — кэш за ней, а нам остаются свои программы: она их не трогает.
fn auto_areas(areas: Areas, svc_up: bool) -> Areas {
    if svc_up { Areas { own_ws: areas.own_ws, ..Default::default() } } else { areas.for_auto() }
}

/// Предложить обновить службу: она устарела, и про эту версию ещё не говорили.
fn offer_update(state: i32, declined: &str, ours: &str) -> bool { state == 3 && declined != ours }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_cleans_what() {
        assert_eq!(auto_areas(Areas::deep(), true), Areas { own_ws: true, ..Default::default() }, "при службе за нами только свои программы");
        assert_eq!(auto_areas(Areas::quick(), true), Areas::default(), "«Безопасная» при службе — нам чистить нечего");
        assert_eq!(auto_areas(Areas { all_ws: true, ..Areas::deep() }, false), Areas::deep());
    }

    #[test]
    fn older_service_needs_update() {
        assert_eq!(state_of(Ok(("0.1.2".into(), true)), "0.1.2", true), (1, true));
        assert_eq!(state_of(Ok(("0.1.1".into(), true)), "0.1.2", true), (3, true), "служба старше программы");
        assert_eq!(state_of(Ok(("0.1.3".into(), false)), "0.1.2", true), (1, false), "служба новее, но протокол тот же — работает");
        assert_eq!(state_of(Err(SvcErr::NotInstalled), "0.1.2", false), (2, false));
        assert_eq!(state_of(Err(SvcErr::NotInstalled), "0.1.2", true), (7, false), "канала нет, а служба есть — остановлена или упала");
        assert_eq!(state_of(Err(SvcErr::Outdated { service: "0.0.1".into() }), "0.1.2", true), (3, false));
    }

    /// Чистить нечем — не выдаём за «освобождено» случайное колебание памяти.
    #[test]
    fn nothing_done_is_not_freed() {
        let r = clean_now(Areas::default(), &[]);
        assert!(!r.done && r.freed == 0 && r.note.is_some());
    }

    #[test]
    fn trouble_is_told() {
        let r = |failed: &[&str], note| Cleaned { was: 0, freed: 0, failed: failed.iter().map(|s| s.to_string()).collect(), note, done: true };
        assert_eq!(trouble(&r(&[], None)), "");
        assert_eq!(trouble(&r(&["Кэш реестра"], None)), "Не очистилось: Кэш реестра. Попробуйте ещё раз");
        assert_eq!(trouble(&r(&[], Some("Без службы"))), "Без службы");
    }

    #[test]
    fn offer_once_per_version() {
        assert!(offer_update(3, "", "0.1.3"));
        assert!(!offer_update(3, "0.1.3", "0.1.3"), "отказался от этой версии — не спрашиваем");
        assert!(offer_update(3, "0.1.3", "0.1.4"), "новая версия — спросим снова");
        assert!(!offer_update(1, "", "0.1.3"));
        assert!(!offer_update(2, "", "0.1.3"), "не установлена — не навязываем");
    }
}

pub struct App {
    pub settings: Settings,
    /// загрузка памяти за час для графика: тик трея раз в 2 с → 1800 точек
    pub hist: Ring,
    last_icon: Option<(u8, trayicon::Level, bool, trayicon::Look)>,
    pub busy: bool,
    /// утечки: сэмпл своих процессов раз в минуту; помеченные pid — для списка программ
    leak: Tracker,
    pub leaks: HashSet<u32>,
    started: Instant,
    ticks: u64,
    /// автоочистка без службы — сама программа по `settings.auto`
    sched: Scheduler,
    /// служба отвечает (проверка раз в минуту): тогда автоочистку делает она, а мы только просим паузу
    svc_up: bool,
    last_pause_sent: Option<u64>,
    was_fullscreen: bool,
    /// после «Поджать»: pid → (отметка, удалось, когда) — видно в окне несколько секунд
    pub trimmed: HashMap<u32, (String, bool, Instant)>,
    pub last_clean: Option<LastClean>,
    /// почему горячая клавиша не работает; пусто — работает
    pub hotkey_error: String,
}

/// Последняя очистка: освобождено и было занято до неё (байт), всё ли получилось, когда.
#[derive(Clone, Copy)]
pub struct LastClean { pub freed: u64, pub was: u64, pub whole: bool, pub at: Instant }

/// Сколько секунд держится отметка «−640 МБ» у строки.
const BADGE_S: u64 = 8;

impl App {
    fn new(settings: Settings) -> Self {
        Self { settings, hist: Ring::new(1800), last_icon: None, busy: false, leak: Tracker::new(), leaks: HashSet::new(), started: Instant::now(), ticks: 0, sched: Scheduler::new(Default::default()), svc_up: false, last_pause_sent: None, was_fullscreen: false, trimmed: HashMap::new(), last_clean: None, hotkey_error: String::new() }
    }

    /// Настройки автоочистки поменялись — планировщику и подменю трея.
    pub fn apply_auto(&mut self) {
        self.sched.set_config(self.settings.auto);
        tray::set_auto(window::current(self.settings.auto, 0), window::auto_text(self.settings.auto, true));
    }

    /// Отметка у строки процесса, пока свежая: (текст, удалось).
    pub fn badge(&self, pid: u32) -> (String, bool) {
        match self.trimmed.get(&pid) {
            Some((t, ok, at)) if at.elapsed().as_secs() < BADGE_S => (t.clone(), *ok),
            _ => (String::new(), true),
        }
    }

    /// Итог последней очистки для окон: («2,4 ГБ», «5 мин назад»); не было — пусто.
    pub fn last_clean_text(&self) -> (String, String) {
        self.last_clean.map_or_else(Default::default, |c| (frame::fmt_size(c.freed), frame::ago(c.at.elapsed().as_secs())))
    }
}

/// «Поджать» у строки: поджать, запомнить итог и показать его в окнах.
pub fn trim(app: &Shared, pid: u32) {
    let (text, ok) = frame::trim_badge(clean::trim_pid(pid));
    applog::log(&format!("поджать {pid}: {text}"));
    app.borrow_mut().trimmed.insert(pid, (text, ok, Instant::now()));
    window::refresh(app);
    // отметка гаснет сама
    let a = Rc::downgrade(app);
    slint::Timer::single_shot(Duration::from_secs(BADGE_S), move || if let Some(a) = a.upgrade() { window::refresh(&a); });
}

/// Зарегистрировать горячую клавишу из настроек; ошибка — строкой для окна настроек.
pub fn apply_hotkey(app: &Shared) -> String {
    let s = app.borrow().settings.hotkey.clone();
    let err = register(&s);
    tray::set_hotkey_name(if err.is_empty() { s } else { String::new() });
    app.borrow_mut().hotkey_error = err.clone();
    err
}

fn register(s: &str) -> String {
    if s.trim().is_empty() { tray::set_hotkey(0, 0); return String::new(); }
    match hotkey::parse(s) {
        None => { tray::set_hotkey(0, 0); "Не понял сочетание. Пример: Ctrl+F1 или Ctrl+Shift+M".into() }
        Some((m, vk)) if !tray::set_hotkey(m, vk) => "Это сочетание уже занято другой программой".into(),
        Some(_) => String::new(),
    }
}

pub type Shared = Rc<RefCell<App>>;

/// Программа для проверки окон на живом экране: настройки по умолчанию, без трея и таймеров.
#[cfg(test)]
pub fn test_app() -> Shared {
    let app: Shared = Rc::new(RefCell::new(App::new(Settings::default())));
    for i in 0..900 { app.borrow_mut().hist.push(60 + (i / 60 % 15) as u8); }
    APP.with(|s| *s.borrow_mut() = Some(app.clone()));
    app
}

pub fn run(open_settings: bool, after: bool) {
    let elevated = rustyram::winsys::is_elevated();
    // «без UAC»: обычный запуск просит планировщик запустить нас с правами и выходит (если тот не смог — работаем как есть)
    if !after && !elevated && !tray::running() && Settings::load().admin_start && rustyram::admintask::run() { return; }
    if after { tray::wait_previous(); }
    if !tray::single() { return; }
    let open_settings = open_settings || (after && std::fs::remove_file(reopen_marker()).is_ok());
    // окна маленькие и живут недолго: рисуем видеокартой, нет OpenGL — программно
    let sel = || slint::BackendSelector::new().with_winit_window_attributes_hook(frame::window_attributes);
    if sel().renderer_name("femtovg".into()).select().is_err() { let _ = sel().renderer_name("software".into()).select(); }
    let app: Shared = Rc::new(RefCell::new(App::new(Settings::load())));
    APP.with(|s| *s.borrow_mut() = Some(app.clone()));
    let a = app.clone();
    tray::install(move |cmd| on_cmd(&a, cmd));
    tray::set_can_install(!install::is_installed() && !install::is_dev_build());
    if let Ok(exe) = std::env::current_exe() { rustyram::update::cleanup(&exe); }
    // автозапуск мог остаться на старом пути (установка в профиле до 0.1.7)
    if install::is_installed() {
        if app.borrow().settings.autostart { let _ = rustyram::winsys::set_autostart(true); }
        install::cleanup_legacy();
    }
    app.borrow_mut().apply_auto();
    let err = apply_hotkey(&app);
    if !err.is_empty() { applog::log(&format!("горячая клавиша: {err}")); }
    tick(&app);
    probe_service();
    window::check_updates_quietly();
    if open_settings { window::open(&app, Page::Main); }
    let timer = slint::Timer::default();
    let a = app.clone();
    timer.start(slint::TimerMode::Repeated, Duration::from_secs(2), move || tick(&a));
    let _ = slint::run_event_loop_until_quit();
}

/// Раз в 2 с: значок и подсказка (значок перерисовывается, только когда меняется число или цвет).
pub(crate) fn invalidate_icon(app:&Shared) {app.borrow_mut().last_icon=None;}

fn tick(app: &Shared) {
    let st = mem::status();
    let mut a = app.borrow_mut();
    a.hist.push(st.load_pct);
    a.ticks += 1;
    if a.ticks.is_multiple_of(30) { sample_leaks(&mut a); }
    if a.ticks.is_multiple_of(30) { probe_service(); }
    let auto_clean = if a.ticks.is_multiple_of(3) { auto_tick(&mut a, st.load_pct) } else { None };
    let lvl = trayicon::level(st.load_pct, a.settings.warn_pct, a.settings.danger_pct);
    let ap = a.settings.appearance.clamped();
    // эмблема с искоркой — пару секунд после очистки
    let spark = a.last_clean.is_some_and(|c| c.at.elapsed() < Duration::from_secs(3));
    let look = trayicon::Look { logo: ap.tray == 0, frame: ap.tray_frame, spark };
    let key = (st.load_pct.min(99), lvl, tray::light_taskbar(), look);
    if a.last_icon != Some(key) {
        a.last_icon = Some(key);
        tray::set_status(trayicon::render(key.0, lvl, tray::icon_size(), key.2, look), &trayicon::tip(&st));
    }
    drop(a);
    if let Some(areas) = auto_clean { start_clean_with(app, areas, true); }
    window::refresh(app);
}

/// Раз в ~6 с. Игра на весь экран — пауза (себе и службе, раз в 30 с). Дальше — свой планировщик: Some — пора, и вот что чистить.
fn auto_tick(a: &mut App, load_pct: u8) -> Option<Areas> {
    let now = now_s();
    let full = a.settings.pause_in_fullscreen && fullscreen::foreground_is_fullscreen();
    if full != a.was_fullscreen {
        a.was_fullscreen = full;
        applog::log(if full { "пауза: приложение на весь экран" } else { "пауза снята" });
    }
    if full {
        a.sched.pause_ping(now);
        if a.svc_up && a.last_pause_sent.is_none_or(|t| now.saturating_sub(t) >= 30) {
            a.last_pause_sent = Some(now);
            std::thread::spawn(|| { if let Ok(mut c) = Conn::open(TIMEOUT) { let _ = c.call(Request::Pause); } });
        }
    }
    let areas = auto_areas(a.settings.areas, a.svc_up);
    if a.busy || areas == Areas::default() { return None; }
    let why = a.sched.due(now, load_pct, rustyram::winsys::on_battery())?;
    applog::log(&format!("автоочистка: {why:?}"));
    Some(areas)
}

/// Сколько секунд назад служба чистила в последний раз; None — ещё не чистила или не ответила.
pub fn service_last() -> Option<u64> {
    match Conn::open(TIMEOUT).ok()?.call(Request::Status) { Ok(Response::Status { last_clean_s, .. }) => last_clean_s, _ => None }
}

/// Служба отвечает? В фоне, итог — в `App.svc_up`. Устарела — один раз на версию сказать об этом.
fn probe_service() {
    std::thread::spawn(|| {
        let (state, admin) = service_state();
        // устаревшая или новая служба всё равно работает и чистит сама — второй автоочистки не нужно
        let up = matches!(state, 1 | 3 | 6);
        let last = if up { service_last() } else { None };
        let _ = slint::invoke_from_event_loop(move || APP.with(|a| if let Some(a) = a.borrow().as_ref() {
            a.borrow_mut().svc_up = up;
            window::set_service(a, state, admin, last);
            let ask = offer_update(state, &a.borrow().settings.svc_update_declined, env!("CARGO_PKG_VERSION"));
            if ask {
                { let mut a = a.borrow_mut(); a.settings.svc_update_declined = env!("CARGO_PKG_VERSION").into(); let _ = a.settings.save(); }
                tray::toast_to("Служба RustyRAM устарела", "Чистит прежняя версия. Щёлкните, чтобы обновить.", crate::Page::Auto);
            }
        }));
    });
}

/// «Установить в «Пуск»»: через UAC в Program Files, ярлыки; запустить копию оттуда и уйти.
pub fn install_to_start() {
    use std::sync::atomic::{AtomicBool, Ordering};
    static BUSY: AtomicBool = AtomicBool::new(false);
    if BUSY.swap(true, Ordering::SeqCst) { return; } // второй щелчок, пока ставится
    window::app_wait(3, "");
    // UAC, копирование и ярлыки через PowerShell — секунды; трей и окна не должны замирать
    std::thread::spawn(|| {
        let r = install::install_elevated();
        let _ = slint::invoke_from_event_loop(move || {
            BUSY.store(false, Ordering::SeqCst);
            window::app_wait(0, r.as_ref().err().map(String::as_str).unwrap_or_default());
            match r {
                Ok(exe) => {
                    tray::release();
                    match install::launch(&exe, install::SETTINGS_ARG) {
                        Ok(()) => tray::exit_now(),
                        Err(e) => tray::toast("RustyRAM", &format!("Установлено, но не запустилось: {e}")),
                    }
                }
                Err(e) => tray::toast("Не удалось установить", &e),
            }
        });
    });
}

/// Раз в минуту: кто из своих программ растёт уже час — уведомить один раз и пометить в списке программ.
fn sample_leaks(a: &mut App) {
    let list = rustyram::procs::own();
    let now = a.started.elapsed().as_secs();
    let found = a.leak.sample(now, &list);
    a.leaks.retain(|pid| list.iter().any(|p| p.pid == *pid));
    for s in found {
        a.leaks.insert(s.pid);
        if a.settings.notify {
            tray::toast_to(&format!("Процесс {} растёт уже час", s.name.strip_suffix(".exe").unwrap_or(&s.name)),
                &format!("+{} МБ — похоже на утечку памяти. Перезапуск программы вернёт память.", s.grown / MB), crate::Page::Programs);
        }
    }
}

pub fn open_settings(app: &Shared) { window::open(app, Page::Main); }

/// Аргумент установки службы: сразу с правилами программы (один набор на всё).
pub fn install_service_arg(app: &Shared) -> String {
    format!("--install-service {}", rustyram::ipc::config_arg(&app.borrow().settings.service_config()))
}

/// «Поджать» у программы целиком: все её процессы, итог — у каждой строки.
pub fn trim_group(app: &Shared, key: &str) {
    let pids: Vec<u32> = rustyram::procs::own().into_iter().filter(|p| p.name.to_lowercase() == key).map(|p| p.pid).collect();
    let got: Vec<Option<u64>> = pids.iter().map(|&pid| clean::trim_pid(pid)).collect();
    let freed = if got.iter().all(Option::is_none) { None } else { Some(got.iter().flatten().sum()) };
    let (text, ok) = frame::trim_badge(freed);
    applog::log(&format!("поджать {key} ({} шт.): {text}", pids.len()));
    { let mut a = app.borrow_mut(); for pid in &pids { a.trimmed.insert(*pid, (text.clone(), ok, Instant::now())); } }
    window::refresh(app);
    let a = Rc::downgrade(app);
    slint::Timer::single_shot(Duration::from_secs(BADGE_S), move || if let Some(a) = a.upgrade() { window::refresh(&a); });
}

fn on_cmd(app: &Shared, cmd: TrayCmd) {
    match cmd {
        TrayCmd::Toggle => window::toggle(app),
        TrayCmd::Menu => crate::menu::show(app),
        TrayCmd::Settings => open_settings(app),
        TrayCmd::Install => install_to_start(),
        TrayCmd::CheckUpdates => { window::open(app, Page::About); window::check_updates(); }
        TrayCmd::Clean | TrayCmd::Hotkey => start_clean(app),
        TrayCmd::Toast => window::open(app, tray::toast_page()),
        TrayCmd::Quit => tray::exit_now(),
        TrayCmd::Threshold(v) => {
            { let mut a = app.borrow_mut(); a.settings.auto = window::from_tray(a.settings.auto, v); a.apply_auto(); }
            window::rules_changed(app);
        }
    }
}

/// Отмечен только кэш, а чистить его нечем — чистим свои программы: просьба не должна пропасть впустую.
pub fn start_clean(app: &Shared) {
    let areas = app.borrow().settings.areas;
    if areas.only_system() && !window::system_ok() { start_clean_own(app) } else { start_clean_with(app, areas, false) }
}

/// Только свои программы, что бы ни было отмечено: это работает и без службы.
pub fn start_clean_own(app: &Shared) { start_clean_with(app, Areas { own_ws: true, ..Default::default() }, false); }

/// `auto` — почистили сами, без просьбы: если чистить было нечем, молчим.
fn start_clean_with(app: &Shared, areas: Areas, auto: bool) {
    let exclude = {
        let mut a = app.borrow_mut();
        if a.busy { return; }
        a.busy = true;
        a.settings.exclude.clone()
    };
    // отклик сразу: кнопки «нажаты» и крутятся; цифры обновит finish_clean
    window::set_busy(true);
    // поток не держит Rc (он не Send): результат вернётся в поток UI через event loop и APP
    std::thread::spawn(move || {
        let started = Instant::now();
        let r = clean_now(areas, &exclude);
        // быстрая очистка не должна мелькнуть: «Очищаю…» видно хотя бы полсекунды
        if let Some(rest) = Duration::from_millis(500).checked_sub(started.elapsed()) { std::thread::sleep(rest); }
        let _ = slint::invoke_from_event_loop(move || APP.with(|a| if let Some(app) = a.borrow().as_ref() { finish_clean(app, r, areas, auto) }));
    });
}

thread_local! {
    /// Состояние программы для колбэков из фоновых потоков (живёт в потоке UI).
    pub static APP: RefCell<Option<Shared>> = const { RefCell::new(None) };
}

/// Что сказать об очистке, кроме числа: чего не вышло. Пусто — всё получилось.
fn trouble(r: &Cleaned) -> String {
    match r.note {
        Some(n) => n.into(),
        None if r.failed.is_empty() => String::new(),
        None => format!("Не очистилось: {}. Попробуйте ещё раз", r.failed.join(", ")),
    }
}

fn finish_clean(app: &Shared, r: Cleaned, areas: Areas, auto: bool) {
    let mb = r.freed / MB;
    let trouble = trouble(&r);
    let notify = {
        let mut a = app.borrow_mut();
        a.busy = false;
        if r.done {
            a.settings.freed_total_mb += mb;
            // «~1,8 ГБ» на кнопке учится только на том, что эта кнопка и чистит
            if areas == a.settings.areas { a.settings.note_freed(mb); }
            a.last_clean = Some(LastClean { freed: r.freed, was: r.was, whole: trouble.is_empty(), at: Instant::now() });
            let _ = a.settings.save();
        }
        a.settings.notify && !auto
    };
    let fell_back = !auto && !areas.needs_service() && app.borrow().settings.areas.only_system();
    applog::log(&match (r.done, trouble.as_str()) {
        (true, "") => format!("очистка: освобождено {mb} МБ"),
        (true, t) => format!("очистка: освобождено {mb} МБ. {t}"),
        (false, t) => format!("очистка: {t}"),
    });
    // окно на виду — итог в нём, всплывающее уведомление лишнее
    if !window::in_front() {
        if r.done {
            if notify {
                let title = app.borrow().last_clean.as_ref().map(|c| window::verdict(c).0).unwrap_or_default();
                tray::toast(&title, if !trouble.is_empty() { &trouble } else if fell_back { "Очищены ваши программы. Для кэша Windows нужна служба" } else { "Программы работают как раньше" });
            }
        } else if !auto {
            // просили почистить, а не вышло: об этом говорим, даже когда уведомления об итогах выключены
            tray::toast("Память не очищена", &trouble);
        }
    }
    window::cleaned(trouble);
    tick(app);
}
