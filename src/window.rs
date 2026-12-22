//! Окно RustyRAM — одно на всё: его открывает и значок в трее, и ярлык. Главная страница, «Все программы»,
//! «Настройки», «Что чистить», «Память» и «О программе». Всё применяется сразу; правила автоочистки одни
//! на программу и службу. Окно живёт, только пока открыто: закрыли — уничтожаем и отдаём память системе.
use crate::app::{self, Shared};
use crate::{frame, AreaRow, Cfg, MainWindow, Page, Pick, ProcItem, Theme, Usage};
use rustyram::ipc::{Request, Response};
use rustyram::settings::{Areas, Auto, Preset, ServiceConfig};
use rustyram::svc_client::{Conn, TIMEOUT};
use rustyram::{mem, procs, trayicon, update, winsys};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

/// Размер окна в логических пикселях — как в ui/main.slint; на маленьком экране оно ниже.
const SIZE: (f32, f32) = (400.0, 690.0);
/// Сколько программ на главной.
const TOP: usize = 5;

/// Области очистки по уровням: ключ, название, что это и чем грозит, уровень
/// (0 — безопасно, 1 — заметно, 2 — будут тормоза: только вручную, автоочистка их не трогает).
const AREAS: [(&str, &str, &str, i32); 6] = [
    ("standby_low", "Список ожидания с низким приоритетом", "Самая малоценная часть кэша Windows. Сброс почти не замедляет работу.", 0),
    ("registry", "Кэш реестра", "Сжать данные реестра в памяти. Незаметно.", 0),
    ("combine", "Объединение одинаковых страниц", "Хранить одинаковые страницы памяти одной копией. Сама очистка — несколько секунд, после неё незаметно.", 0),
    ("file_cache", "Системный файловый кэш", "Недавно открытые файлы переходят в кэш Windows и остаются под рукой. Почти незаметно.", 0),
    ("own_ws", "Ваши программы", "Выгрузить из ОЗУ всё, чем ваши программы сейчас не пользуются. Свёрнутые программы при возврате на миг подтормаживают. Работает без прав администратора.", 1),
    ("all_ws", "Все программы", "То же для всех программ и служб компьютера сразу. Потом подтормаживает всё, что открыто.", 2),
];

/// Выпадающие списки автоочистки: порог (%), пауза между очистками (мин), таймер (мин); 0 — «выкл».
pub(crate) const THRESHOLDS: &[u32] = &[0, 60, 70, 75, 80, 85, 90, 95];
const COOLDOWNS: &[u32] = &[1, 2, 5, 10, 15, 30];
const EVERY: &[u32] = &[0, 5, 10, 15, 30, 60, 120];
const LISTS: [(&[u32], &str); 3] = [(THRESHOLDS, "%"), (COOLDOWNS, "мин"), (EVERY, "мин")];

/// Стандартные значения и нынешнее, если его там нет (из старых настроек или файла).
pub(crate) fn choices(base: &[u32], cur: u32) -> Vec<u32> {
    let mut v = base.to_vec();
    if !v.contains(&cur) { v.push(cur); v.sort(); }
    v
}

pub(crate) fn label(v: u32, unit: &str) -> String {
    match v {
        0 => "выкл".into(),
        _ if unit == "мин" && v >= 60 && v.is_multiple_of(60) => format!("{} ч", v / 60),
        _ => format!("{v} {unit}"),
    }
}

/// Что показать в списке `which`: выключенное — «выкл».
pub(crate) fn current(a: Auto, which: usize) -> u32 {
    match which {
        0 => if a.enabled && a.threshold_on { a.threshold_pct as u32 } else { 0 },
        1 => a.cooldown_min,
        _ => if a.enabled { a.every_min } else { 0 },
    }
}

/// Выбрали `v` в списке `which`. Порог и таймер оба «выкл» — автоочистки нет.
pub(crate) fn picked(mut a: Auto, which: usize, v: u32) -> Auto {
    if !a.enabled { a.threshold_on = false; a.every_min = 0; }
    match which {
        0 if v == 0 => a.threshold_on = false,
        0 => { a.threshold_on = true; a.threshold_pct = v as u8; }
        1 => a.cooldown_min = v,
        _ => a.every_min = v,
    }
    a.enabled = a.threshold_on || a.every_min > 0;
    a
}

fn pick_model(a: Auto, which: usize) -> Pick {
    let (base, unit) = LISTS[which];
    let cur = current(a, which);
    let v = choices(base, cur);
    let options: Vec<slint::SharedString> = v.iter().map(|x| label(*x, unit).into()).collect();
    Pick { options: ModelRc::new(VecModel::from(options)), index: v.iter().position(|x| *x == cur).unwrap_or(0) as i32 }
}

/// Номер в списке → значение (тот же список, что показан).
fn pick_value(a: Auto, which: usize, index: i32) -> u32 {
    choices(LISTS[which].0, current(a, which)).get(index as usize).copied().unwrap_or(0)
}

fn slot<'a>(a: &'a mut Areas, key: &str) -> &'a mut bool {
    match key {
        "own_ws" => &mut a.own_ws, "all_ws" => &mut a.all_ws, "file_cache" => &mut a.file_cache,
        "standby_low" => &mut a.standby_low, "registry" => &mut a.registry, _ => &mut a.combine,
    }
}

/// Строка области очистки для «Что чистить». Недоступная показывается с замком и без галочки.
#[derive(Debug, Clone, PartialEq)]
pub struct Row { pub key: &'static str, pub checked: bool, pub locked: bool, pub hint: &'static str }

/// Свои программы чистятся всегда; остальное — только через службу и только администратором.
pub fn area_rows(mut areas: Areas, service_ok: bool, admin: bool) -> Vec<Row> {
    AREAS.iter().map(|(key, ..)| {
        let hint = if *key == "own_ws" { "" } else if !service_ok { "Нужна служба — установите её в настройках" } else if !admin { "Только для администратора" } else { "" };
        Row { key, checked: *slot(&mut areas, key) && hint.is_empty(), locked: !hint.is_empty(), hint }
    }).collect()
}

fn area_model(areas: Areas, service_ok: bool, admin: bool) -> ModelRc<AreaRow> {
    let rows: Vec<AreaRow> = area_rows(areas, service_ok, admin).iter().zip(AREAS).map(|(r, (_, title, text, tier))| AreaRow {
        title: title.into(), text: text.into(), checked: r.checked, locked: r.locked, hint: r.hint.into(), tier,
    }).collect();
    ModelRc::new(VecModel::from(rows))
}

fn preset_index(a: &Areas) -> i32 { match a.preset() { Preset::Quick => 0, Preset::Deep => 1, Preset::Custom => 2 } }

thread_local! {
    static WIN: RefCell<Option<MainWindow>> = const { RefCell::new(None) };
    /// Фокус у окна: (сейчас, когда потеряло). Щелчок по значку сначала забирает фокус, а потом приходит сам.
    static FOCUS: Cell<(bool, Option<Instant>)> = const { Cell::new((false, None)) };
    /// Программы на главной по порядку (ключи) — чтобы строки не прыгали под мышью и после «Поджать».
    static SHOWN: RefCell<Vec<String>> = const { RefCell::new(vec![]) };
    /// Служба: (состояние, служба считает нас админом).
    static SVC: Cell<(i32, bool)> = const { Cell::new((0, false)) };
    /// правила, по которым сейчас чистит служба (как она их прислала); None — не знаем
    static SVC_CFG: RefCell<Option<ServiceConfig>> = const { RefCell::new(None) };
    /// найденное обновление: с exe и SHA-256 из GitHub — иначе не предлагаем
    static PENDING: RefCell<Option<update::Release>> = const { RefCell::new(None) };
    static NOTE: RefCell<String> = const { RefCell::new(String::new()) };
    static UPDATE_STATUS: RefCell<String> = const { RefCell::new(String::new()) };
    /// «Все программы»: порядок (0 — имя, 1 — всего, 2 — в ОЗУ, 3 — в подкачке), по возрастанию; строка поиска
    static SORT: Cell<(i32, bool)> = const { Cell::new((2, false)) };
    static FILTER: RefCell<String> = const { RefCell::new(String::new()) };
    /// чип над списком: 0 — все, 1 — тяжёлые, 2 — браузеры, 3 — свёрнутые
    static CHIP: Cell<i32> = const { Cell::new(0) };
    /// раскрытые программы (ключ — имя exe строчными)
    static OPEN: RefCell<std::collections::HashSet<String>> = RefCell::new(Default::default());
}

/// «Тяжёлая» программа — от 500 МБ своей памяти.
const HEAVY: u64 = 500 * 1024 * 1024;

/// «Все программы»: чип, поиск по имени файла и названию, сортировка, первые 40.
/// `windows` — (pid со свёрнутыми окнами, pid с открытыми): свёрнутая — есть свёрнутое окно и нет открытых.
pub fn proc_list(v: &[procs::Proc], filter: &str, chip: i32, key: i32, asc: bool,
    windows: &(std::collections::HashSet<u32>, std::collections::HashSet<u32>)) -> Vec<procs::Group> {
    let f = filter.trim().to_lowercase();
    let mut g = procs::groups(v);
    g.retain(|g| (f.is_empty() || g.key.contains(&f) || frame::proc_name(&g.name, &g.path).to_lowercase().contains(&f)) && match chip {
        1 => g.private >= HEAVY,
        2 => procs::is_browser(&g.key),
        3 => g.procs.iter().any(|p| windows.0.contains(&p.pid)) && !g.procs.iter().any(|p| windows.1.contains(&p.pid)),
        _ => true,
    });
    match key {
        0 => g.sort_by_cached_key(|g| frame::proc_name(&g.name, &g.path).to_lowercase()),
        2 => g.sort_by_key(|g| g.ws),
        3 => g.sort_by_key(|g| g.swapped()),
        _ => g.sort_by_key(|g| g.private),
    }
    if !asc { g.reverse(); }
    g.truncate(40);
    g
}

/// Служба чистит по тем же правилам, что у программы? Белый список сравниваем нормализованным.
pub fn same_rules(svc: &ServiceConfig, ours: &ServiceConfig) -> bool {
    use rustyram::settings::normalize_exclude;
    svc.areas == ours.areas && svc.auto == ours.auto && normalize_exclude(&svc.exclude) == normalize_exclude(&ours.exclude)
}

/// «1 процесс», «3 процесса», «7 процессов».
pub fn processes(n: usize) -> String {
    let w = match (n % 10, n % 100) { (1, 11) => "процессов", (1, _) => "процесс", (2..=4, 12..=14) => "процессов", (2..=4, _) => "процесса", _ => "процессов" };
    format!("{n} {w}")
}

/// Самые большие программы для главной. `held` — прежние строки, если менять порядок сейчас нельзя.
pub fn top(mut g: Vec<procs::Group>, held: Option<&[String]>) -> Vec<procs::Group> {
    g.sort_by_key(|g| std::cmp::Reverse(g.ws));
    if let Some(keys) = held {
        // прежние — на своих местах, на место закрытых — следующие по размеру
        let place = |g: &procs::Group| keys.iter().position(|k| *k == g.key).unwrap_or(usize::MAX);
        g.sort_by_key(place);
    }
    g.truncate(TOP);
    g
}

/// Щелчок по значку: окно на виду — закрыть, иначе открыть или поднять. `lost` — сколько назад оно потеряло фокус.
fn click_closes(focused: bool, lost: Option<Duration>, minimized: bool) -> bool {
    !minimized && (focused || lost.is_some_and(|t| t < Duration::from_millis(400)))
}

fn win() -> Option<MainWindow> { WIN.with(|w| w.borrow().as_ref().map(|w| w.clone_strong())) }

/// Окно открыто и не свёрнуто.
pub fn is_visible() -> bool { win().is_some_and(|w| !w.window().is_minimized()) }

pub fn toggle(app: &Shared) {
    let Some(w) = win() else { return open(app, Page::Main) };
    let (focused, lost) = FOCUS.with(Cell::get);
    if click_closes(focused, lost.map(|t| t.elapsed()), w.window().is_minimized()) { return close(); }
    w.window().set_minimized(false);
    frame::to_front(w.window());
}

/// Новое окно — у значка в трее; открытое остаётся, где его оставили.
pub fn open(app: &Shared, page: Page) {
    let w = match win() {
        Some(w) => w,
        None => {
            let icon = crate::tray::icon_rect().unwrap_or_else(frame::cursor);
            let (work, scale) = frame::monitor_at(&icon);
            let height = SIZE.1.min(((work.bottom - work.top) as f32 / scale) - 24.0).max(320.0);
            let size = ((SIZE.0 * scale).round() as i32, (height * scale).round() as i32);
            let pos = trayicon::place(icon, work, size);
            frame::place_next(pos, size, true);
            let w = match MainWindow::new() { Ok(w) => w, Err(e) => return rustyram::applog::log(&format!("окно: {e}")) };
            w.set_fit_height(height);
            wire(app, &w);
            WIN.with(|c| *c.borrow_mut() = Some(w.clone_strong()));
            SVC.with(|s| s.set((0, false)));
            FOCUS.with(|f| f.set((false, None)));
            NOTE.with(|n| n.borrow_mut().clear());
            w
        }
    };
    w.global::<Theme>().set_win10(winsys::is_win10());
    w.global::<Theme>().set_shield(frame::shield());
    w.global::<Cfg>().set_page(page);
    fill(app, &w);
    check_service();
    let _ = w.show();
    frame::round(w.window());
    w.window().set_minimized(false);
    frame::to_front(w.window());
}

fn close() {
    let Some(w) = WIN.with(|w| w.borrow_mut().take()) else { return };
    let _ = w.hide();
    // уничтожать окно изнутри его же обработчика нельзя — следующим кругом цикла событий
    slint::Timer::single_shot(Duration::ZERO, move || drop(w));
    frame::trim_self_later();
}

/// Колбэки окна. Каждый берёт `App` из `APP`, чтобы окно не держало его сильной ссылкой.
fn wire(app: &Shared, w: &MainWindow) {
    use slint::winit_030::{EventResult, WinitWindowAccessor, winit::event::WindowEvent};
    let with_app = |f: fn(&Shared)| move || app::APP.with(|a| if let Some(a) = a.borrow().as_ref() { f(a) });
    w.window().on_close_requested(|| { close(); slint::CloseRequestResponse::HideWindow });
    w.window().on_winit_window_event(|_, e| {
        if let WindowEvent::Focused(on) = e { FOCUS.with(|f| f.set((*on, (!on).then(Instant::now)))); }
        EventResult::Propagate
    });
    let a = app.clone();
    let cfg = w.global::<Cfg>();
    cfg.on_page_changed(move || { if let Some(w) = win() { fill(&a, &w); } });
    cfg.on_close(close);
    cfg.on_minimize(|| if let Some(w) = win() { w.window().set_minimized(true); });
    cfg.on_drag(|| if let Some(w) = win() { let _ = w.window().with_winit_window(|w| w.drag_window()); });
    cfg.on_sort_procs(|key| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() {
        // тот же столбец — обратный порядок; новый: имя по алфавиту, числа — от больших
        SORT.with(|s| { let (k, asc) = s.get(); s.set(if k == key { (key, !asc) } else { (key, key == 0) }); });
        refresh(a);
    }));
    cfg.on_filter_procs(|t| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() {
        FILTER.with(|f| *f.borrow_mut() = t.to_string());
        refresh(a);
    }));
    cfg.on_trim(|pid| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() { app::trim(a, pid as u32) }));
    cfg.on_trim_group(|key| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() { app::trim_group(a, &key) }));
    cfg.on_set_chip(|i| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() { CHIP.with(|c| c.set(i)); refresh(a); }));
    cfg.on_toggle_group(|key| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() {
        OPEN.with(|o| { let mut o = o.borrow_mut(); if !o.remove(key.as_str()) { o.insert(key.to_string()); } });
        refresh(a);
    }));
    cfg.on_toggle_exclude(|key| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() {
        {
            let mut s = a.borrow_mut();
            let ex = &mut s.settings.exclude;
            match ex.iter().position(|k| *k == key.as_str()) { Some(i) => { ex.remove(i); } None => ex.push(key.to_string()) }
            s.settings.exclude = rustyram::settings::normalize_exclude(&s.settings.exclude);
        }
        rules_changed(a);
    }));
    cfg.on_set_threshold(|v| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() {
        { let mut s = a.borrow_mut(); let auto = s.settings.auto; s.settings.auto = picked(auto, 0, v.max(0) as u32); s.apply_auto(); }
        rules_changed(a);
    }));
    cfg.on_set_mode(|service| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() {
        let svc = SVC.with(|c| c.get().0);
        if !service { elevated("--uninstall-service".into()) }
        else if svc == 7 { elevated("--restart-service".into()) }
        else if matches!(svc, 2..=4) { elevated(app::install_service_arg(a)) }
    }));
    cfg.on_apply_service(|| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() { push_rules(a) }));
    cfg.on_clean_now(with_app(app::start_clean));
    cfg.on_set_preset(|i| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() {
        a.borrow_mut().settings.areas = if i == 0 { Areas::quick() } else { Areas::deep() };
        rules_changed(a);
    }));
    cfg.on_toggle_area(|i| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() {
        { let mut s = a.borrow_mut(); let v = slot(&mut s.settings.areas, AREAS[i as usize].0); *v = !*v; }
        rules_changed(a);
    }));
    cfg.on_changed(with_app(read_back));
    w.global::<Theme>().on_appearance_changed(|| app::APP.with(|a| if let Some(app) = a.borrow().as_ref() && let Some(w) = win() {
        let t = w.global::<Theme>();
        app.borrow_mut().settings.appearance = rustyram::settings::Appearance {
            brightness: t.get_brightness().clamp(0, 2) as u8, motion: t.get_motion(),
            tray: t.get_tray_mode().clamp(0, 1) as u8, tray_frame: t.get_tray_frame().clamp(0, 2) as u8,
        };
        app::invalidate_icon(app);
        save_and_fill(app);
    }));
    cfg.on_pick(|which, i| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() {
        {
            let mut s = a.borrow_mut();
            let auto = s.settings.auto;
            s.settings.auto = picked(auto, which as usize, pick_value(auto, which as usize, i));
            s.apply_auto();
        }
        rules_changed(a);
    }));
    cfg.on_hotkey_key(|text, ctrl, alt, shift, meta| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() {
        match rustyram::hotkey::from_key(&text, ctrl, alt, shift, meta) {
            Some(k) => set_hotkey(a, k),
            None => if let Some(w) = win() {
                w.global::<Cfg>().set_hotkey_error("Нужно сочетание с Ctrl, Alt, Shift или Win и буквой, цифрой или F1–F24".into());
            },
        }
    }));
    cfg.on_hotkey_clear(|| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() { set_hotkey(a, String::new()) }));
    cfg.on_install(|| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() { elevated(app::install_service_arg(a)) }));
    cfg.on_start_service(|| elevated("--restart-service".into()));
    cfg.on_open_log(|| {
        let p = rustyram::service::install::log_path();
        let _ = std::process::Command::new("explorer").arg(format!("/select,{}", p.display())).spawn();
    });
    cfg.on_open_url(|u| { let _ = std::process::Command::new("explorer").arg(u.as_str()).spawn(); });
    cfg.on_check_updates(check_updates);
    cfg.on_apply_update(apply_update);
    cfg.on_install_start(app::install_to_start);
    cfg.on_restart_admin(app::restart_elevated);
    let a = app.clone();
    cfg.on_set_admin_start(move |on| app::toggle_admin_start(&a, on));
}

/// Новое сочетание: зарегистрировать сразу, занято — подсветить.
fn set_hotkey(app: &Shared, k: String) {
    app.borrow_mut().settings.hotkey = k;
    let err = app::apply_hotkey(app);
    if let Some(w) = win() { w.global::<Cfg>().set_hotkey_error(err.into()); }
    save_and_fill(app);
}

fn picks(a: Auto) -> ModelRc<Pick> { ModelRc::new(VecModel::from((0..3).map(|i| pick_model(a, i)).collect::<Vec<_>>())) }

/// Поменялись правила очистки: сохранить и, если служба работает, дать их и ей.
pub(crate) fn rules_changed(app: &Shared) {
    save_and_fill(app);
    // с правами — молча сразу; без прав — кнопка «Применить к службе» (одно окно UAC на все правки)
    if SVC.with(|c| c.get().0) == 1 && winsys::is_elevated() { push_rules(app); }
}

/// Отдать службе правила программы: с правами — по каналу, без — через UAC (`--svc-config`).
fn push_rules(app: &Shared) {
    let cfg = app.borrow().settings.service_config();
    if winsys::is_elevated() {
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
                check_service();
            });
        });
    } else {
        elevated(format!("--svc-config {}", rustyram::ipc::config_arg(&cfg)));
    }
}

pub(crate) fn save_and_fill(app: &Shared) {
    let _ = app.borrow().settings.save();
    if let Some(w) = win() { fill(app, &w); }
}

/// Всё из настроек — в окно.
fn fill(app: &Shared, w: &MainWindow) {
    let cfg = w.global::<Cfg>();
    let s = app.borrow().settings.clone();
    crate::appearance::apply(w.global::<Theme>(), s.appearance);
    cfg.set_version(env!("CARGO_PKG_VERSION").into());
    let (svc, admin) = SVC.with(|c| c.get());
    cfg.set_svc(svc);
    cfg.set_admin(admin);
    let elevated = winsys::is_elevated();
    cfg.set_elevated(elevated);
    cfg.set_admin_member(winsys::in_admin_group());
    cfg.set_admin_start(s.admin_start);
    cfg.set_preset(preset_index(&s.areas));
    let est = s.est_mb[preset_index(&s.areas) as usize];
    cfg.set_estimate(if est > 0 { format!("~{}", frame::fmt_size(est * 1024 * 1024)) } else { String::new() }.into());
    cfg.set_battery(s.auto.pause_on_battery);
    cfg.set_threshold(if s.auto.enabled && s.auto.threshold_on { s.auto.threshold_pct as i32 } else { 0 });
    cfg.set_last_threshold(s.auto.threshold_pct as i32);
    let svc_cfg = SVC_CFG.with(|c| c.borrow().clone());
    cfg.set_svc_dirty(svc == 1 && svc_cfg.is_some_and(|c| !same_rules(&c, &s.service_config())));
    tray_previews(w, s.appearance);
    // с правами администратора чистим системное и без службы
    cfg.set_areas(area_model(s.areas, svc == 1 || elevated, admin || elevated));
    cfg.set_picks(picks(s.auto));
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

/// Занято и свободно из `total` — для полосы и подписей под ней.
fn usage(used: u64, total: u64) -> Usage {
    let share = if total == 0 { 0.0 } else { used as f32 / total as f32 };
    Usage {
        text: format!("{} из {}\u{a0}ГБ", trayicon::gb(used), trayicon::gb(total)).into(), free: frame::fmt_size(total.saturating_sub(used)).into(),
        share, pct: (share * 100.0).round() as i32,
    }
}

/// Память, подкачка и кэш — в окно. Подкачка выключена — её строки нет.
fn show_memory(cfg: &Cfg, st: &mem::Status) {
    cfg.set_ram(usage(st.used(), st.total));
    cfg.set_has_swap(st.swap_total > 0);
    cfg.set_swap(usage(st.swap, st.swap_total));
    cfg.set_commit(usage(st.commit, st.commit_limit));
    // у кэша своего предела нет: доля — от всей памяти
    cfg.set_cache(Usage { text: frame::fmt_size(st.cache).into(), free: "".into(), ..usage(st.cache, st.total) });
}

/// Обновить строки на месте: замена всей модели пересоздала бы их и сбросила подсветку под мышью.
fn sync(old: ModelRc<ProcItem>, rows: Vec<ProcItem>) -> ModelRc<ProcItem> {
    if old.row_count() != rows.len() { return ModelRc::new(VecModel::from(rows)); }
    for (i, r) in rows.into_iter().enumerate() { if old.row_data(i).as_ref() != Some(&r) { old.set_row_data(i, r); } }
    old
}

/// Строка программы целиком.
fn item(a: &app::App, g: &procs::Group, expanded: bool) -> ProcItem {
    let first = g.procs[0].pid;
    let (badge, badge_ok) = a.badge(first);
    ProcItem {
        pid: first as i32, key: g.key.as_str().into(), name: frame::proc_name(&g.name, &g.path).into(), count: g.procs.len() as i32, child: false, expanded,
        excluded: a.settings.exclude.contains(&g.key),
        leak: g.procs.iter().any(|p| a.leaks.contains(&p.pid)),
        mb: frame::fmt_size(g.private).into(), ws: frame::fmt_size(g.ws).into(), swap: frame::fmt_size(g.swapped()).into(),
        badge: badge.into(), badge_ok, icon: frame::proc_icon(&g.path),
    }
}

/// Строка одного процесса раскрытой программы.
fn child(a: &app::App, g: &procs::Group, p: &procs::Proc) -> ProcItem {
    let (badge, badge_ok) = a.badge(p.pid);
    ProcItem {
        pid: p.pid as i32, key: g.key.as_str().into(), name: format!("PID {}", p.pid).into(), count: 1, child: true, expanded: false,
        excluded: false, leak: a.leaks.contains(&p.pid),
        mb: frame::fmt_size(p.private).into(), ws: frame::fmt_size(p.ws).into(), swap: frame::fmt_size(p.swapped()).into(),
        badge: badge.into(), badge_ok, icon: Default::default(),
    }
}

/// Живые цифры: раз в тик трея, пока окно открыто.
pub fn refresh(app: &Shared) {
    let Some(w) = win() else { return };
    let cfg = w.global::<Cfg>();
    let st = mem::status();
    let a = app.borrow();
    show_memory(&cfg, &st);
    cfg.set_level(match trayicon::level(st.load_pct, a.settings.warn_pct, a.settings.danger_pct) {
        trayicon::Level::Normal => 0, trayicon::Level::Warn => 1, trayicon::Level::Danger => 2,
    });
    let mb = a.settings.freed_total_mb;
    cfg.set_freed_text(if mb >= 10 * 1024 { format!("{}\u{a0}ГБ", mb / 1024) } else { frame::fmt_mb(mb * 1024 * 1024) }.into());
    cfg.set_busy(a.busy);
    let (freed, ago) = a.last_clean_text();
    cfg.set_last_freed(freed.into());
    cfg.set_last_ago(ago.into());
    let (svc, admin) = SVC.with(Cell::get);
    let note = NOTE.with(|n| n.borrow().clone());
    cfg.set_clean_note(if !note.is_empty() { note } else { hint(svc, admin, a.settings.areas.needs_service() && !winsys::is_elevated()).to_string() }.into());
    match cfg.get_page() {
        Page::Main => {
            let list = SHOWN.with(|s| {
                let mut s = s.borrow_mut();
                let g = procs::groups(&procs::own());
                let marked = g.iter().any(|g| s.contains(&g.key) && !a.badge(g.procs[0].pid).0.is_empty());
                let list = top(g, (marked || cfg.get_top_hover()).then_some(s.as_slice()));
                *s = list.iter().map(|g| g.key.clone()).collect();
                list
            });
            cfg.set_top(sync(cfg.get_top(), list.iter().map(|g| item(&a, g, false)).collect()));
        }
        Page::Memory => {
            let (line, area) = rustyram::history::graph_path(&a.hist.values(), a.hist.cap(), 308.0, 64.0);
            cfg.set_line(line.into());
            cfg.set_area(area.into());
            cfg.set_times(ModelRc::new(VecModel::from(chart_times(winsys::local_minutes()))));
        }
        Page::Programs => {
            let (key, asc) = SORT.with(Cell::get);
            let chip = CHIP.with(Cell::get);
            let windows = if chip == 3 { procs::window_pids() } else { Default::default() };
            let list = FILTER.with(|f| proc_list(&procs::own(), &f.borrow(), chip, key, asc, &windows));
            let in_ram: u64 = list.iter().map(|g| g.ws).sum();
            let n: usize = list.iter().map(|g| g.procs.len()).sum();
            cfg.set_proc_sort(key);
            cfg.set_proc_asc(asc);
            cfg.set_chip(chip);
            cfg.set_proc_footer(format!("Программ: {}, {}, в памяти {}", list.len(), processes(n), frame::fmt_size(in_ram)).into());
            let rows = OPEN.with(|o| {
                let open = o.borrow();
                list.iter().flat_map(|g| {
                    let expanded = g.procs.len() > 1 && open.contains(&g.key);
                    let children = if expanded { g.procs.as_slice() } else { &[] };
                    std::iter::once(item(&a, g, expanded)).chain(children.iter().map(|p| child(&a, g, p))).collect::<Vec<_>>()
                }).collect()
            });
            cfg.set_procs(sync(cfg.get_procs(), rows));
        }
        _ => {}
    }
}

/// Подсказка вместо пояснения к режиму: что будет почищено при нынешней службе и правах.
fn hint(svc: i32, admin: bool, needs_service: bool) -> &'static str {
    match (svc, needs_service) {
        (2 | 4 | 7, true) => "Без службы очищаются только ваши программы",
        (3, _) => "Служба устарела — обновите её",
        (6, _) => "Служба новее программы — обновите программу",
        (1, true) if !admin => "Системную память чистит служба сама, вручную — администратор",
        _ => "",
    }
}

/// Подписи под графиком за час: час назад, −45, −30, −15 мин и сейчас — «14:50» … «15:50».
pub fn chart_times(now_min: u32) -> Vec<slint::SharedString> {
    (0..5).rev().map(|k| {
        let m = (now_min + 24 * 60 - 15 * k) % (24 * 60);
        format!("{:02}:{:02}", m / 60, m % 60).into()
    }).collect()
}

/// Значок трея, как он будет выглядеть на тёмной и светлой панели задач (настоящие пиксели, 32 × 32).
fn tray_previews(w: &MainWindow, ap: rustyram::settings::Appearance) {
    let ap = ap.clamped();
    let look = trayicon::Look { logo: ap.tray == 0, frame: ap.tray_frame, spark: false };
    let img = |light: bool| {
        let px = trayicon::pixels(62, trayicon::Level::Normal, 32, light, look);
        let rgba: Vec<u8> = px.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, (p >> 24) as u8]).collect();
        slint::Image::from_rgba8(slint::SharedPixelBuffer::clone_from_slice(&rgba, 32, 32))
    };
    let t = w.global::<Theme>();
    t.set_tray_on_dark(img(false));
    t.set_tray_on_light(img(true));
}

/// Только «Очистка…» на кнопке — сразу по нажатию, остальное догонит тик.
pub fn set_busy(busy: bool) {
    if let Some(w) = win() { w.global::<Cfg>().set_busy(busy); }
}

/// Замечание к очистке (без службы, нет прав) — под кнопкой, пока окно открыто.
pub fn cleaned(text: String) { NOTE.with(|n| *n.borrow_mut() = text); }

/// Окно → настройки: прочитать, проверить, сохранить, применить.
fn read_back(app: &Shared) {
    let Some(w) = win() else { return };
    let cfg = w.global::<Cfg>();
    {
        let mut a = app.borrow_mut();
        let s = &mut a.settings;
        s.pause_in_fullscreen = cfg.get_fullscreen();
        s.auto.pause_on_battery = cfg.get_battery();
        s.notify = cfg.get_notify();
        if s.autostart != cfg.get_autostart() {
            s.autostart = cfg.get_autostart();
            let _ = winsys::set_autostart(s.autostart);
        }
        a.apply_auto();
    }
    rules_changed(app);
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
            SVC_CFG.with(|c| *c.borrow_mut() = cfg);
            app::APP.with(|a| if let Some(a) = a.borrow().as_ref() { fill(a, &w) });
        });
    });
}

/// Установить/удалить службу или отдать ей правила: себя же с ключом через UAC, потом — спросить службу заново.
fn elevated(arg: String) {
    if let Some(w) = win() { w.global::<Cfg>().set_svc(5); w.global::<Cfg>().set_svc_note("".into()); }
    std::thread::spawn(move || {
        let r = std::env::current_exe().ok().and_then(|exe| winsys::run_elevated(&exe, &arg));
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
    set_update("Проверка обновлений…".into(), true);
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
    slint::Timer::single_shot(Duration::from_secs(60), || {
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

/// «Обновить до …». Установленная копия: обновляет сама себя через UAC (`--update`) — в Program Files
/// программа с обычными правами не пишет. Неустановленная (dist, скачанная): скачать, сверить SHA-256, подменить exe.
/// Потом — запустить новую копию и уйти.
fn apply_update() {
    let Some(rel) = PENDING.with(|p| p.borrow().clone()) else { return };
    set_update("Загрузка обновления…".into(), true);
    std::thread::spawn(move || {
        let r = (|| -> Result<std::path::PathBuf, String> {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            if crate::install::is_installed() {
                return match winsys::run_elevated(&exe, crate::install::UPDATE_ARG) {
                    Some(0) => Ok(exe),
                    None => Err("нужны права администратора, а в окне UAC отказались".into()),
                    Some(_) => Err("подробности — в журнале службы".into()),
                };
            }
            let (url, digest) = (rel.exe_url.ok_or("нет exe")?, rel.digest.ok_or("нет SHA-256")?);
            let bytes = update::https_get(&url, |_, _| {})?;
            update::verify(&bytes, &digest)?;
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

    const SHOTS: [(&str, Page, u32); 8] = [("main", Page::Main, 690), ("programs", Page::Programs, 690), ("settings", Page::Settings, 1500), ("areas", Page::Areas, 690),
        ("memory", Page::Memory, 690), ("about", Page::About, 690), ("small", Page::Main, 480), ("noswap", Page::Main, 690)];

    /// Окно с правдоподобным содержимым — для снимков и проверок щелчков.
    fn sample(dark: bool) -> MainWindow {
        const MB: u64 = 1 << 20;
        let w = MainWindow::new().unwrap();
        let t = w.global::<Theme>();
        t.set_dark(dark);
        // в тесте время не идёт: без анимации переходы не доиграли бы
        t.set_motion(false);
        t.set_win10(winsys::is_win10());
        t.set_shield(frame::shield());
        let c = w.global::<Cfg>();
        c.set_version("0.5.0".into());
        show_memory(&c, &mem::Status { total: 15667 * MB, avail: 4915 * MB, load_pct: 69, commit: 14540 * MB, commit_limit: 32256 * MB, cache: 2253 * MB, swap: 1126 * MB, swap_total: 3994 * MB });
        let mut ring = rustyram::history::Ring::new(1800);
        for i in 0..1800 { ring.push((60.0 + 15.0 * (i as f32 / 120.0).sin()) as u8); }
        let (line, area) = rustyram::history::graph_path(&ring.values(), 1800, 308.0, 64.0);
        c.set_line(line.into()); c.set_area(area.into());
        c.set_times(ModelRc::new(VecModel::from(chart_times(15 * 60 + 50))));
        let windir = std::env::var("SystemRoot").unwrap_or(r"C:\Windows".into());
        let row = |name: &str, count, mb: u64, exe: &str| ProcItem {
            pid: 1, key: name.to_lowercase().into(), name: name.into(), count, ws: frame::fmt_size(mb * MB).into(), mb: frame::fmt_size(mb * 2 * MB).into(), swap: frame::fmt_size(mb * MB).into(),
            badge_ok: true, icon: frame::proc_icon(&std::path::Path::new(&windir).join(exe).to_string_lossy()), ..Default::default()
        };
        let edge = row("Microsoft Edge", 9, 1945, r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe");
        let files = row("Проводник", 6, 969, "explorer.exe");
        let shell = ProcItem { badge: "−640\u{a0}МБ".into(), ..row("Windows PowerShell", 1, 489, r"System32\WindowsPowerShell\v1.0\powershell.exe") };
        let rdp = ProcItem { leak: true, excluded: true, ..row("Подключение к удалённому рабочему столу", 12, 453, "нет.exe") };
        let note = row("Блокнот", 1, 435, "notepad.exe");
        c.set_top(ModelRc::new(VecModel::from(vec![edge.clone(), files.clone(), shell.clone(), rdp.clone(), note.clone()])));
        let pid = |p: u32, mb| ProcItem { child: true, name: format!("PID {p}").into(), ..row("edge", 1, mb, "") };
        c.set_procs(ModelRc::new(VecModel::from(vec![ProcItem { expanded: true, ..edge }, pid(1204, 1200), pid(9812, 745), files, shell, rdp, note])));
        c.set_proc_footer("Программ: 5, 29 процессов, в памяти 4,2 ГБ".into());
        c.set_areas(area_model(Areas { all_ws: true, ..Areas::deep() }, true, true));
        c.set_picks(picks(Auto::default()));
        c.set_hotkey("Ctrl+F1".into());
        c.set_last_freed("2,4 ГБ".into()); c.set_last_ago("5 мин назад".into());
        c.set_admin_member(true);
        c.set_svc(1); c.set_svc_log(r"C:\ProgramData\RustyRAM\service.log".into());
        c.set_estimate("~1,8 ГБ".into()); c.set_freed_text("17 ГБ".into()); c.set_threshold(90); c.set_battery(true); c.set_fullscreen(true); c.set_autostart(true);
        tray_previews(&w, rustyram::settings::Appearance::default());
        w
    }

    /// Все страницы рисуются в обеих темах; кадры — в target/win-*.bmp.
    #[test]
    fn pages_render() {
        crate::test_ui::init();
        for dark in [false, true] {
            let w = sample(dark);
            let c = w.global::<Cfg>();
            w.show().unwrap();
            for (name, page, h) in SHOTS {
                if name == "noswap" { c.set_has_swap(false); c.set_svc(2); c.set_clean_note(hint(2, false, true).into()); }
                w.set_fit_height(h as f32);
                w.window().set_size(slint::PhysicalSize::new(400, h));
                c.set_page(page);
                let px = crate::test_ui::render(400, h);
                assert_eq!([px[0][3], px[399][3], px[(h as usize - 1) * 400][3], px[h as usize * 400 - 1][3]], [0; 4], "{name}: углы окна прозрачные");
                let bg = px[400 * 100 + 6];
                assert!(px.iter().filter(|p| **p != bg).count() > 5000, "страница {name} почти пустая");
                crate::test_ui::save_bmp(&format!("{}/target/win-{name}-{}.bmp", env!("CARGO_MANIFEST_DIR"), if dark { "dark" } else { "light" }), 400, h, &px);
            }
        }
    }

    /// Мышью: действия у строки программы видны только под мышью и попадают в ту программу; «Назад» возвращает откуда пришли.
    #[test]
    fn mouse_and_keys_work() {
        use slint::platform::{Key, PointerEventButton::Left, WindowEvent::*};
        crate::test_ui::init();
        let w = sample(true);
        let c = w.global::<Cfg>();
        let got = std::rc::Rc::new(RefCell::new(vec![]));
        let g = got.clone(); c.on_trim_group(move |k| g.borrow_mut().push(format!("trim {k}")));
        let g = got.clone(); c.on_toggle_exclude(move |k| g.borrow_mut().push(format!("keep {k}")));
        w.show().unwrap();
        w.window().set_size(slint::PhysicalSize::new(400, 690));
        let at = |x: f32, y: f32| slint::LogicalPosition::new(x, y);
        let send = |e| w.window().dispatch_event(e);
        let click = |x, y| { let position = at(x, y); send(PointerMoved { position }); crate::test_ui::render(400, 690); send(PointerPressed { position, button: Left }); send(PointerReleased { position, button: Left }); };
        let before = crate::test_ui::render(400, 690);
        // строка «Проводник» — вторая в списке; ищем её по подсветке
        let y = (300..620).step_by(4).find(|y| { send(PointerMoved { position: at(60.0, *y as f32) }); c.get_top_hover() }).expect("строки программ не найдены") as f32 + 36.0 + 14.0;
        send(PointerMoved { position: at(200.0, y) });
        let hover = crate::test_ui::render(400, 690);
        assert_ne!(before[y as usize * 400 + 60..y as usize * 400 + 340], hover[y as usize * 400 + 60..y as usize * 400 + 340], "под мышью появились действия");
        crate::test_ui::save_bmp(&format!("{}/target/win-hover-dark.bmp", env!("CARGO_MANIFEST_DIR")), 400, 690, &hover);
        for x in (190..330).step_by(10) { click(x as f32, y); }
        let seen: std::collections::BTreeSet<String> = got.borrow().iter().cloned().collect();
        assert_eq!(seen.into_iter().collect::<Vec<_>>(), ["keep проводник", "trim проводник"], "оба действия — для программы под мышью");
        // шестерёнка → настройки → «Что чистить» → Esc возвращает в настройки → Esc на главную
        click(400.0 - 92.0 - 26.0, 22.0);
        assert_eq!(c.get_page(), Page::Settings);
        c.invoke_go(Page::Areas);
        let esc = || { send(KeyPressed { text: Key::Escape.into() }); send(KeyReleased { text: Key::Escape.into() }); };
        esc();
        assert_eq!(c.get_page(), Page::Settings);
        esc();
        assert_eq!(c.get_page(), Page::Main);
        let closed = std::rc::Rc::new(Cell::new(false));
        let f = closed.clone(); c.on_close(move || f.set(true));
        esc();
        assert!(closed.get(), "Esc на главной закрывает окно");
    }

    /// Окно и меню на живом экране: `cargo test --bin RustyRAM -- --ignored live` → target/live-*.bmp.
    /// Настройки не трогает и ничего не чистит: только открывает, снимает и закрывает.
    #[test]
    #[ignore]
    fn windows_live() {
        use slint::winit_030::winit::{event_loop::EventLoop, platform::windows::EventLoopBuilderExtWindows};
        let renderer = std::env::var("RENDERER").unwrap_or("femtovg".into());
        let mut b = EventLoop::with_user_event();
        b.with_any_thread(true);
        slint::BackendSelector::new().with_winit_window_attributes_hook(frame::window_attributes).with_winit_event_loop_builder(b).renderer_name(renderer).select().unwrap();
        let app = app::test_app();
        let shot = |name: &str, h: isize, fill| crate::test_ui::grab_window(h, &format!("{}/target/live-{name}.bmp", env!("CARGO_MANIFEST_DIR")), fill);
        const DARK: [u8; 3] = [0x12; 3];
        const LIGHT: [u8; 3] = [0xfb; 3];
        let theme = |a: &Shared, b: u8| a.borrow_mut().settings.appearance.brightness = b;
        let me = || frame::hwnd_of(win().unwrap().window());
        let go = |p| win().unwrap().global::<Cfg>().invoke_go(p);
        // шаги по очереди: что сделать и через сколько мс — следующий
        let a = app.clone();
        let steps: Vec<(u64, Box<dyn Fn()>)> = vec![
            (900, { let a = a.clone(); Box::new(move || { theme(&a, 1); open(&a, Page::Main); crate::test_ui::on_top(me()) }) }),
            // раскрытый список порога: у него свои скруглённые углы
            (400, Box::new(move || {
                shot("main", me(), DARK);
                let position = slint::LogicalPosition::new(170.0, 600.0);
                let button = slint::platform::PointerEventButton::Left;
                for e in [slint::platform::WindowEvent::PointerMoved { position }, slint::platform::WindowEvent::PointerPressed { position, button },
                    slint::platform::WindowEvent::PointerReleased { position, button }] { win().unwrap().window().dispatch_event(e); }
            })),
            (300, Box::new(move || { shot("list", me(), DARK); win().unwrap().window().dispatch_event(slint::platform::WindowEvent::KeyPressed { text: slint::platform::Key::Escape.into() }) })),
            (200, Box::new(move || go(Page::Programs))),
            (400, Box::new(move || { shot("programs", me(), DARK); go(Page::Settings) })),
            (400, Box::new(move || { shot("settings", me(), DARK); go(Page::Memory) })),
            (400, { let a = a.clone(); Box::new(move || { shot("memory", me(), DARK); theme(&a, 2); open(&a, Page::Main) }) }),
            // щелчок по значку при окне впереди закрывает его
            (200, { let a = a.clone(); Box::new(move || { shot("main-light", me(), LIGHT); FOCUS.with(|f| f.set((true, None))); toggle(&a); assert!(win().is_none()) }) }),
            (900, { let a = a.clone(); Box::new(move || { theme(&a, 1); crate::menu::show(&a) }) }),
            (0, Box::new(move || { assert!(crate::menu::hwnd() != 0, "меню само закрылось"); shot("menu", crate::menu::hwnd(), [0x1f; 3]); slint::quit_event_loop().unwrap() })),
        ];
        // следующий шаг ставим после предыдущего: просроченные таймеры Slint выполняет подряд, без перерисовки между ними
        thread_local!(static FAILED: Cell<bool> = const { Cell::new(false) });
        fn run(mut steps: std::vec::IntoIter<(u64, Box<dyn Fn()>)>) {
            let Some((wait, f)) = steps.next() else { return };
            // сбой не оставляет окно висеть на экране: закрываем его и выходим из цикла, а падает тест уже после
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).is_err() {
                close();
                crate::menu::close();
                FAILED.set(true);
                return slint::quit_event_loop().unwrap();
            }
            slint::Timer::single_shot(Duration::from_millis(wait), move || run(steps));
        }
        slint::Timer::single_shot(Duration::from_millis(50), move || run(steps.into_iter()));
        slint::run_event_loop_until_quit().unwrap();
        assert!(!FAILED.get(), "сбой в одном из шагов, текст выше");
    }

    #[test]
    fn top_programs_hold_still() {
        let g = |key: &str, ws| procs::Group { key: key.into(), name: key.into(), path: String::new(), procs: vec![], private: ws, ws };
        let keys = |g: Vec<procs::Group>| g.into_iter().map(|g| g.key).collect::<Vec<_>>();
        let now = || vec![g("a", 1), g("b", 5), g("c", 3), g("d", 9), g("e", 7), g("f", 8)];
        assert_eq!(keys(top(now(), None)), ["d", "f", "e", "b", "c"], "от больших, пять штук");
        let held = ["b", "a", "нет", "c"].map(String::from);
        assert_eq!(keys(top(now(), Some(&held))), ["b", "a", "c", "d", "f"], "прежние на местах, дальше — по размеру");
    }

    #[test]
    fn tray_click_toggles_window() {
        let ms = Duration::from_millis;
        assert!(click_closes(true, None, false), "окно впереди — закрыть");
        assert!(click_closes(false, Some(ms(120)), false), "фокус забрал сам щелчок по значку");
        assert!(!click_closes(false, Some(ms(5000)), false), "окно за другими — поднять, а не закрыть");
        assert!(!click_closes(false, Some(ms(120)), true), "свёрнутое — развернуть");
    }

    #[test]
    fn memory_numbers() {
        let u = usage(3 << 30, 4 << 30);
        assert_eq!((u.text.as_str(), u.free.as_str(), u.pct), ("3 из 4\u{a0}ГБ", "1\u{a0}ГБ", 75));
        assert_eq!((usage(0, 0).pct, usage(0, 0).share), (0, 0.0), "подкачки нет — без деления на ноль");
    }

    #[test]
    fn hint_by_service() {
        assert_eq!(hint(2, false, true), "Без службы очищаются только ваши программы");
        assert_eq!(hint(2, false, false), "");
        assert_eq!(hint(1, true, true), "");
        assert!(hint(1, false, true).contains("администратор"));
        assert_eq!(hint(6, true, false), "Служба новее программы — обновите программу");
    }

    #[test]
    fn process_list_sorts_and_filters() {
        const MB: u64 = 1024 * 1024;
        let p = |pid, name: &str, private, ws| procs::Proc { pid, name: name.into(), private, ws, path: String::new() };
        let v = vec![p(1, "Code.exe", 30 * MB, 10 * MB), p(2, "chrome.exe", 400 * MB, 40 * MB), p(4, "chrome.exe", 300 * MB, 1), p(3, "Telegram.exe", 20 * MB, 5 * MB)];
        let none = Default::default();
        let keys = |g: Vec<procs::Group>| g.iter().map(|g| g.key.clone()).collect::<Vec<_>>();
        assert_eq!(keys(proc_list(&v, "", 0, 1, false, &none)), ["chrome.exe", "code.exe", "telegram.exe"], "по программам, всего — от больших");
        assert_eq!(proc_list(&v, "", 0, 1, false, &none)[0].procs.len(), 2, "два процесса хрома — одна строка");
        assert_eq!(keys(proc_list(&v, "", 0, 0, true, &none)), ["chrome.exe", "code.exe", "telegram.exe"], "имя без учёта регистра");
        assert_eq!(keys(proc_list(&v, " TELE", 0, 1, false, &none)), ["telegram.exe"], "поиск без учёта регистра");
        assert_eq!(keys(proc_list(&v, "", 1, 1, false, &none)), ["chrome.exe"], "тяжёлые — от 500 МБ на программу");
        assert_eq!(keys(proc_list(&v, "", 2, 1, false, &none)), ["chrome.exe"], "браузеры");
        let w = ([3u32].into_iter().collect(), [2u32].into_iter().collect());
        assert_eq!(keys(proc_list(&v, "", 3, 1, false, &w)), ["telegram.exe"], "свёрнутые: окно свёрнуто, открытых нет");
        assert_eq!(processes(1), "1 процесс");
        assert_eq!(processes(3), "3 процесса");
        assert_eq!(processes(11), "11 процессов");
        assert_eq!(processes(22), "22 процесса");
    }

    #[test]
    fn chart_times_wrap_midnight() {
        let t: Vec<String> = chart_times(20).iter().map(|s| s.to_string()).collect();
        assert_eq!(t, ["23:20", "23:35", "23:50", "00:05", "00:20"]);
    }

    #[test]
    fn service_rules_compared_loosely() {
        let ours = ServiceConfig { exclude: vec!["Game.exe".into()], ..ServiceConfig::default() };
        let svc = ServiceConfig { exclude: vec!["game.exe".into()], ..ServiceConfig::default() };
        assert!(same_rules(&svc, &ours), "регистр в белом списке не важен");
        assert!(!same_rules(&ServiceConfig { areas: Areas::deep(), ..svc }, &ours));
    }

    #[test]
    fn dropdown_values() {
        assert_eq!(choices(THRESHOLDS, 88), [0, 60, 70, 75, 80, 85, 88, 90, 95]);
        assert_eq!(choices(COOLDOWNS, 5), COOLDOWNS);
        assert_eq!(label(0, "%"), "выкл");
        assert_eq!(label(90, "%"), "90 %");
        assert_eq!(label(120, "мин"), "2 ч");
        assert_eq!(label(30, "мин"), "30 мин");
        let a = Auto { threshold_on: false, every_min: 0, ..Auto::default() };
        assert_eq!(picked(a, 0, 90), Auto { threshold_on: true, threshold_pct: 90, ..a }, "порог включили");
        let off = picked(Auto::default(), 0, 0);
        assert!(!off.threshold_on && off.enabled, "таймер ещё работает");
        let none = picked(off, 2, 0);
        assert!(!none.enabled && none.every_min == 0, "всё выключено");
        assert_eq!(picked(Auto::default(), 1, 15).cooldown_min, 15);
        assert_eq!(current(Auto { threshold_on: false, ..Auto::default() }, 0), 0);
    }

    #[test]
    fn area_rows_hints() {
        let a = Areas::deep();
        let find = |rows: &[Row], k: &str| rows.iter().find(|r| r.key == k).cloned().unwrap();
        let no_svc = area_rows(a, false, true);
        assert_eq!(no_svc.len(), 6);
        let st = find(&no_svc, "all_ws");
        assert!(st.locked && !st.checked && st.hint.starts_with("Нужна служба"), "недоступное — с замком и без галочки");
        assert!(!find(&no_svc, "own_ws").locked && find(&no_svc, "own_ws").checked);
        let user = area_rows(a, true, false);
        assert_eq!(find(&user, "all_ws").hint, "Только для администратора");
        assert!(find(&user, "all_ws").locked);
        let admin = area_rows(Areas::quick(), true, true);
        assert_eq!(admin.len(), AREAS.len());
        assert_eq!(find(&admin, "all_ws"), Row { key: "all_ws", checked: false, locked: false, hint: "" });
        // уровни: быстрая — только зелёные, глубокая — без красных
        for (key, .., tier) in AREAS {
            let mut q = Areas::quick();
            assert_eq!(*slot(&mut q, key), tier == 0, "{key}");
            let mut d = Areas::deep();
            assert_eq!(*slot(&mut d, key), tier < 2, "{key}");
        }
    }
}
