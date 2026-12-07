//! Программа в трее: значок с процентом, очистка по кнопке, автоочистка без службы.
use crate::tray::{self, TrayCmd};
use rustyram::ipc::{Request, Response};
use rustyram::settings::{Areas, Settings};
use rustyram::svc_client::{Conn, SvcErr, TIMEOUT};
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
            Ok(mut c) if c.is_admin() => match c.call(Request::Clean { areas }) {
                Ok(Response::Cleaned { failed: f, .. }) => failed = f,
                Ok(r) => failed.push(format!("служба: {r:?}")),
                Err(e) => failed.push(format!("служба: {e:?}")),
            },
            Ok(_) => note = Some("Системную очистку делает служба сама; вручную — только администратор"),
            Err(SvcErr::Outdated { .. }) => note = Some("Служба устарела — переустановите её"),
            Err(_) => note = Some("Без службы чищу только ваши программы"),
        }
    }
    if areas.own_ws || areas.all_ws { clean::own_processes(); }
    Cleaned { freed: mem::status().avail.saturating_sub(before), failed, note }
}

pub struct App {
    pub settings: Settings,
    last_icon: Option<(u8, trayicon::Level, bool)>,
    busy: bool,
}

pub type Shared = Rc<RefCell<App>>;

pub fn run() {
    if !tray::single() { return; }
    let app: Shared = Rc::new(RefCell::new(App { settings: Settings::load(), last_icon: None, busy: false }));
    APP.with(|s| *s.borrow_mut() = Some(app.clone()));
    let a = app.clone();
    tray::install(move |cmd| on_cmd(&a, cmd));
    tray::set_can_install(false);
    tick(&app);
    let timer = slint::Timer::default();
    let a = app.clone();
    timer.start(slint::TimerMode::Repeated, Duration::from_secs(2), move || tick(&a));
    let _ = slint::run_event_loop_until_quit();
}

/// Раз в 2 с: значок и подсказка (значок перерисовывается, только когда меняется число или цвет).
fn tick(app: &Shared) {
    let st = mem::status();
    let mut a = app.borrow_mut();
    let lvl = trayicon::level(st.load_pct, a.settings.warn_pct, a.settings.danger_pct);
    let key = (st.load_pct.min(99), lvl, tray::light_taskbar());
    if a.last_icon != Some(key) {
        a.last_icon = Some(key);
        tray::set_status(trayicon::render(key.0, lvl, tray::icon_size(), key.2), &trayicon::tip(&st));
    }
}

fn on_cmd(app: &Shared, cmd: TrayCmd) {
    match cmd {
        TrayCmd::Clean | TrayCmd::Hotkey => start_clean(app),
        TrayCmd::Quit => tray::exit_now(),
        _ => {}
    }
}

pub fn start_clean(app: &Shared) {
    let areas = {
        let mut a = app.borrow_mut();
        if a.busy { return; }
        a.busy = true;
        a.settings.areas
    };
    // поток не держит Rc (он не Send): результат вернётся в поток UI через event loop и APP
    std::thread::spawn(move || {
        let r = clean_now(areas);
        let _ = slint::invoke_from_event_loop(move || APP.with(|a| if let Some(app) = a.borrow().as_ref() { finish_clean(app, r) }));
    });
}

thread_local! {
    /// Состояние программы для колбэков из фоновых потоков (живёт в потоке UI).
    pub static APP: RefCell<Option<Shared>> = const { RefCell::new(None) };
}

fn finish_clean(app: &Shared, r: Cleaned) {
    let mb = r.freed / MB;
    let notify = {
        let mut a = app.borrow_mut();
        a.busy = false;
        a.settings.freed_total_mb += mb;
        let _ = a.settings.save();
        a.settings.notify
    };
    applog::log(&format!("очистка: освобождено {mb} МБ{}", if r.failed.is_empty() { String::new() } else { format!(", не удалось: {}", r.failed.join(", ")) }));
    if notify { tray::toast(&format!("Освобождено {mb} МБ"), r.note.unwrap_or("Память очищена")); }
    tick(app);
}
