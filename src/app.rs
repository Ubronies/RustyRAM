//! Программа в трее: значок с процентом, очистка по кнопке, автоочистка без службы.
use crate::popup;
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
use crate::settings_ui::{self, Section};
use std::collections::{HashMap, HashSet};
use std::time::Instant;
use rustyram::{applog, clean, mem, trayicon};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

const MB: u64 = 1024 * 1024;

/// Итог очистки для уведомления.
pub struct Cleaned { pub freed: u64, pub failed: Vec<String>, pub note: Option<&'static str> }

/// Очистить по галочкам: системное — через службу, если она есть и мы админ; свои процессы — сами.
/// Блокирует: звать из фонового потока.
pub fn clean_now(areas: Areas) -> Cleaned {
    let before = mem::status().avail;
    let mut failed = vec![];
    let mut note = None;
    if areas.needs_service() {
        match Conn::open(TIMEOUT) {
            Ok(mut c) if c.is_admin() => match c.clean(areas) {
                Ok(Response::Cleaned { failed: f, .. }) => failed = f,
                Ok(r) => failed.push(format!("служба: {r:?}")),
                Err(e) => failed.push(format!("служба: {e:?}")),
            },
            Ok(_) => note = Some("Системную очистку делает служба сама; вручную — только администратор"),
            Err(SvcErr::Outdated { .. }) => note = Some("Служба устарела — переустановите её"),
            Err(SvcErr::Newer { .. }) => note = Some("Служба новее программы — обновите программу"),
            Err(_) => note = Some("Без службы чищу только ваши программы"),
        }
    }
    if areas.own_ws || areas.all_ws { clean::own_processes(); }
    Cleaned { freed: mem::status().avail.saturating_sub(before), failed, note }
}

/// Служба для экрана: (0 — проверяю, 1 — работает, 2 — не установлена, 3 — устарела, 4 — не отвечает,
/// 6 — новее программы; служба считает нас админом). 5 — «устанавливаю» — ставит сам экран.
/// Блокирует до 2 с: звать из фонового потока.
pub fn service_state() -> (i32, bool) {
    state_of(Conn::open(TIMEOUT).map(|c| (c.version().to_string(), c.is_admin())), env!("CARGO_PKG_VERSION"))
}

/// Служба старше программы (или со старым протоколом) — 3: её пора обновить вместе с программой.
fn state_of(r: Result<(String, bool), SvcErr>, ours: &str) -> (i32, bool) {
    match r {
        Ok((v, admin)) if rustyram::update::is_newer(ours, &v) => (3, admin),
        Ok((_, admin)) => (1, admin),
        Err(SvcErr::NotInstalled) => (2, false),
        Err(SvcErr::Outdated { .. }) => (3, false),
        Err(SvcErr::Newer { .. }) => (6, false),
        Err(_) => (4, false),
    }
}

/// Спросить самим (через UAC) обновить службу: она устарела, и от этой версии ещё не отказывались.
fn offer_update(state: i32, declined: &str, ours: &str) -> bool { state == 3 && declined != ours }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_service_needs_update() {
        assert_eq!(state_of(Ok(("0.1.2".into(), true)), "0.1.2"), (1, true));
        assert_eq!(state_of(Ok(("0.1.1".into(), true)), "0.1.2"), (3, true), "служба старше программы");
        assert_eq!(state_of(Ok(("0.1.3".into(), false)), "0.1.2"), (1, false), "служба новее, но протокол тот же — работает");
        assert_eq!(state_of(Err(SvcErr::NotInstalled), "0.1.2"), (2, false));
        assert_eq!(state_of(Err(SvcErr::Outdated { service: "0.0.1".into() }), "0.1.2"), (3, false));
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
    last_icon: Option<(u8, trayicon::Level, bool)>,
    pub busy: bool,
    /// утечки: сэмпл своих процессов раз в минуту; помеченные pid — для «Процессов»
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
    /// после «Поджать»: pid → (отметка, удалось, когда) — видно в обоих окнах несколько секунд
    pub trimmed: HashMap<u32, (String, bool, Instant)>,
    /// последняя очистка: (освобождено байт, когда)
    pub last_clean: Option<(u64, Instant)>,
}

/// Сколько секунд держится отметка «−640 МБ» у строки.
const BADGE_S: u64 = 8;

impl App {
    /// Настройки автоочистки поменялись — планировщику и подменю трея.
    pub fn apply_auto(&mut self) {
        self.sched.set_config(self.settings.auto);
        tray::set_threshold(settings_ui::current(self.settings.auto, 0));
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
        self.last_clean.map_or_else(Default::default, |(b, at)| (popup::fmt_size(b), popup::ago(at.elapsed().as_secs())))
    }
}

/// «Поджать» у строки: поджать, запомнить итог и показать его в окнах.
pub fn trim(app: &Shared, pid: u32) {
    let (text, ok) = popup::trim_badge(clean::trim_pid(pid));
    applog::log(&format!("поджать {pid}: {text}"));
    app.borrow_mut().trimmed.insert(pid, (text, ok, Instant::now()));
    popup::refresh(app);
    settings_ui::refresh(app);
    // отметка гаснет сама
    let a = Rc::downgrade(app);
    slint::Timer::single_shot(Duration::from_secs(BADGE_S), move || if let Some(a) = a.upgrade() { popup::refresh(&a); settings_ui::refresh(&a); });
}

/// Зарегистрировать горячую клавишу из настроек; ошибка — строкой для окна настроек.
pub fn apply_hotkey(app: &Shared) -> String {
    let s = app.borrow().settings.hotkey.clone();
    if s.trim().is_empty() { tray::set_hotkey(0, 0); return String::new(); }
    match hotkey::parse(&s) {
        None => { tray::set_hotkey(0, 0); "Не понял сочетание. Пример: Ctrl+F1 или Ctrl+Shift+M".into() }
        Some((m, vk)) if !tray::set_hotkey(m, vk) => "Это сочетание уже занято другой программой".into(),
        Some(_) => String::new(),
    }
}

pub type Shared = Rc<RefCell<App>>;

pub fn run(open_settings: bool) {
    if !tray::single() { return; }
    // окна маленькие и живут недолго: рисуем видеокартой, нет OpenGL — программно
    let sel = || slint::BackendSelector::new().with_winit_window_attributes_hook(popup::window_attributes);
    if sel().renderer_name("femtovg".into()).select().is_err() { let _ = sel().renderer_name("software".into()).select(); }
    let app: Shared = Rc::new(RefCell::new(App { settings: Settings::load(), hist: Ring::new(1800), last_icon: None, busy: false, leak: Tracker::new(), leaks: HashSet::new(), started: Instant::now(), ticks: 0, sched: Scheduler::new(Default::default()), svc_up: false, last_pause_sent: None, was_fullscreen: false, trimmed: HashMap::new(), last_clean: None }));
    APP.with(|s| *s.borrow_mut() = Some(app.clone()));
    let a = app.clone();
    tray::install(move |cmd| on_cmd(&a, cmd));
    tray::set_can_install(!install::is_installed() && !install::is_dev_build());
    if let Ok(exe) = std::env::current_exe() { rustyram::update::cleanup(&exe); }
    if install::is_installed() { install::refresh_icons_if_updated(); }
    app.borrow_mut().apply_auto();
    let err = apply_hotkey(&app);
    if !err.is_empty() { applog::log(&format!("горячая клавиша: {err}")); }
    tick(&app);
    probe_service();
    settings_ui::check_updates_quietly();
    if open_settings { settings_ui::open(&app, Section::Overview); }
    let timer = slint::Timer::default();
    let a = app.clone();
    timer.start(slint::TimerMode::Repeated, Duration::from_secs(2), move || tick(&a));
    let _ = slint::run_event_loop_until_quit();
}

/// Раз в 2 с: значок и подсказка (значок перерисовывается, только когда меняется число или цвет).
fn tick(app: &Shared) {
    let st = mem::status();
    let mut a = app.borrow_mut();
    a.hist.push(st.load_pct);
    a.ticks += 1;
    if a.ticks.is_multiple_of(30) { sample_leaks(&mut a); }
    if a.ticks.is_multiple_of(30) { probe_service(); }
    let auto_clean = a.ticks.is_multiple_of(3) && auto_tick(&mut a, st.load_pct);
    let lvl = trayicon::level(st.load_pct, a.settings.warn_pct, a.settings.danger_pct);
    let key = (st.load_pct.min(99), lvl, tray::light_taskbar());
    if a.last_icon != Some(key) {
        a.last_icon = Some(key);
        tray::set_status(trayicon::render(key.0, lvl, tray::icon_size(), key.2), &trayicon::tip(&st));
    }
    drop(a);
    if auto_clean { start_clean_with(app, true); }
    popup::refresh(app);
    settings_ui::refresh(app);
}

/// Раз в ~6 с. Игра на весь экран — пауза (себе и службе, раз в 30 с). Без службы — свой планировщик; true — пора чистить.
fn auto_tick(a: &mut App, load_pct: u8) -> bool {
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
    if a.svc_up || a.busy { return false; }
    match a.sched.due(now, load_pct) {
        Some(why) => { applog::log(&format!("автоочистка: {why:?}")); true }
        None => false,
    }
}

/// Служба отвечает? В фоне, итог — в `App.svc_up`. Устарела — один раз за запуск предложить обновить.
fn probe_service() {
    std::thread::spawn(|| {
        let (state, _) = service_state();
        // устаревшая или новая служба всё равно работает и чистит сама — второй автоочистки не нужно
        let up = matches!(state, 1 | 3 | 6);
        let _ = slint::invoke_from_event_loop(move || APP.with(|a| if let Some(a) = a.borrow().as_ref() {
            a.borrow_mut().svc_up = up;
            let ask = offer_update(state, &a.borrow().settings.svc_update_declined, env!("CARGO_PKG_VERSION"));
            if ask && !OFFERED.with(|o| o.replace(true)) { update_service(); }
        }));
    });
}

/// Обновить службу до этой версии программы: себя же с `--install-service` через UAC. «Нет» — запомнить и больше не спрашивать.
pub fn update_service() {
    applog::log("служба старше программы — предлагаю обновить");
    std::thread::spawn(|| {
        let r = std::env::current_exe().ok().and_then(|exe| rustyram::winsys::run_elevated(&exe, "--install-service"));
        let _ = slint::invoke_from_event_loop(move || {
            match r {
                Some(0) => tray::toast("Служба обновлена", &format!("Теперь она той же версии, что и программа ({})", env!("CARGO_PKG_VERSION"))),
                None => APP.with(|a| if let Some(a) = a.borrow().as_ref() {
                    let mut a = a.borrow_mut();
                    a.settings.svc_update_declined = env!("CARGO_PKG_VERSION").into();
                    let _ = a.settings.save();
                }),
                Some(_) => tray::toast("Службу обновить не удалось", "Подробности — в журнале службы"),
            }
            probe_service();
        });
    });
}

/// «Установить в «Пуск»»: копия в профиль, ярлыки; запустить её и уйти.
pub fn install_to_start() {
    use std::sync::atomic::{AtomicBool, Ordering};
    static BUSY: AtomicBool = AtomicBool::new(false);
    if BUSY.swap(true, Ordering::SeqCst) { return; } // второй щелчок, пока ставится
    // копирование и ярлыки через PowerShell — секунды; трей и окна не должны замирать
    std::thread::spawn(|| {
        let r = install::install();
        let _ = slint::invoke_from_event_loop(move || {
            BUSY.store(false, Ordering::SeqCst);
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

/// Раз в минуту: кто из своих программ растёт уже час — уведомить один раз и пометить в «Процессах».
fn sample_leaks(a: &mut App) {
    let list = rustyram::procs::own();
    let now = a.started.elapsed().as_secs();
    let found = a.leak.sample(now, &list);
    a.leaks.retain(|pid| list.iter().any(|p| p.pid == *pid));
    for s in found {
        a.leaks.insert(s.pid);
        if a.settings.notify {
            tray::toast(&format!("Процесс {} растёт уже час", s.name.strip_suffix(".exe").unwrap_or(&s.name)),
                &format!("+{} МБ — похоже на утечку памяти. Перезапуск программы вернёт память.", s.grown / MB));
        }
    }
}

pub fn open_settings(app: &Shared) { settings_ui::open(app, Section::Overview); }

fn on_cmd(app: &Shared, cmd: TrayCmd) {
    match cmd {
        TrayCmd::Popup => popup::toggle(app),
        TrayCmd::Settings => open_settings(app),
        TrayCmd::Install => install_to_start(),
        TrayCmd::CheckUpdates => { settings_ui::open(app, Section::About); settings_ui::check_updates(); }
        TrayCmd::Clean | TrayCmd::Hotkey => start_clean(app),
        TrayCmd::Quit => tray::exit_now(),
        TrayCmd::Threshold(v) => {
            { let mut a = app.borrow_mut(); a.settings.auto = settings_ui::picked(a.settings.auto, 0, v); a.apply_auto(); }
            settings_ui::save_and_fill(app);
        }
    }
}

pub fn start_clean(app: &Shared) { start_clean_with(app, false); }

/// `auto` — автоочистка: без «тормозных» областей.
fn start_clean_with(app: &Shared, auto: bool) {
    let areas = {
        let mut a = app.borrow_mut();
        if a.busy { return; }
        a.busy = true;
        if auto { a.settings.areas.for_auto() } else { a.settings.areas }
    };
    popup::refresh(app);
    // поток не держит Rc (он не Send): результат вернётся в поток UI через event loop и APP
    std::thread::spawn(move || {
        let r = clean_now(areas);
        let _ = slint::invoke_from_event_loop(move || APP.with(|a| if let Some(app) = a.borrow().as_ref() { finish_clean(app, r) }));
    });
}

thread_local! {
    /// Состояние программы для колбэков из фоновых потоков (живёт в потоке UI).
    pub static APP: RefCell<Option<Shared>> = const { RefCell::new(None) };
    /// за этот запуск уже предлагали обновить службу
    static OFFERED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn finish_clean(app: &Shared, r: Cleaned) {
    let mb = r.freed / MB;
    let notify = {
        let mut a = app.borrow_mut();
        a.busy = false;
        a.settings.freed_total_mb += mb;
        a.last_clean = Some((r.freed, Instant::now()));
        let _ = a.settings.save();
        a.settings.notify
    };
    applog::log(&format!("очистка: освобождено {mb} МБ{}", if r.failed.is_empty() { String::new() } else { format!(", не удалось: {}", r.failed.join(", ")) }));
    let text = format!("Освобождено {}", popup::fmt_size(r.freed));
    let note = r.note.map(str::to_string).unwrap_or_default();
    settings_ui::cleaned(note.clone());
    if popup::is_open() {
        // поп-ап открыт — итог видно в нём, всплывающее уведомление лишнее
        popup::cleaned(app, note);
    } else if notify {
        tray::toast(&text, r.note.unwrap_or("Память очищена"));
    }
    tick(app);
}
