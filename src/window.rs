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
const SIZE: (f32, f32) = (400.0, 760.0);
/// Сколько программ на главной.
const TOP: usize = 5;

/// Области очистки по уровням: ключ, название, что это и чем грозит, уровень
/// (0 — безопасно, 1 — заметно, 2 — будут тормоза: только вручную, автоочистка их не трогает).
const AREAS: [(&str, &str, &str, i32); 6] = [
    ("standby_low", "Список ожидания с низким приоритетом", "Самая малоценная часть кэша Windows. Почти незаметно.", 0),
    ("registry", "Кэш реестра", "Сжать данные реестра в памяти. Незаметно.", 0),
    ("combine", "Объединение одинаковых страниц", "Хранить одинаковые страницы памяти одной копией. Сама очистка — несколько секунд, после неё незаметно.", 0),
    ("file_cache", "Системный файловый кэш", "Файлы, открытые недавно, остаются в памяти, но место сразу достаётся тому, кому нужно. Почти незаметно.", 0),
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

/// Что сейчас действует: порог (`which` 0), пауза (1), таймер (2); выключено — 0.
pub(crate) fn current(a: Auto, which: usize) -> u32 {
    match which {
        0 => if a.enabled && a.threshold_on { a.threshold_pct as u32 } else { 0 },
        1 => a.cooldown_min,
        _ => if a.enabled { a.every_min } else { 0 },
    }
}

/// Что показать в списке окна: у выключенного — значение, к которому вернёт переключатель рядом.
fn shown(a: Auto, which: usize) -> u32 {
    match (which, current(a, which)) {
        (0, 0) => a.threshold_pct as u32,
        (2, 0) => EVERY_WAS.with(Cell::get),
        (_, v) => v,
    }
}

/// Выбрали `v` в списке `which`, 0 — выключили. Порог и таймер оба выключены — автоочистки нет.
pub(crate) fn picked(mut a: Auto, which: usize, v: u32) -> Auto {
    if which == 2 && a.every_min > 0 { EVERY_WAS.with(|e| e.set(a.every_min)); }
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

/// Порог из меню трея. «Выкл» там выключает автоочистку целиком, таймер помним: выбор порога вернёт и его.
pub(crate) fn from_tray(mut a: Auto, v: u32) -> Auto {
    a.enabled = v > 0;
    if v > 0 { a.threshold_on = true; a.threshold_pct = v as u8; }
    a
}

/// Автоочистка словами: «при 90 % и каждые 30 мин». `short` — для меню трея: порог, а без него таймер.
pub(crate) fn auto_text(a: Auto, short: bool) -> String {
    let (at, every) = (format!("при {}", label(current(a, 0), "%")), format!("каждые {}", label(current(a, 2), "мин")));
    match (current(a, 0) > 0, current(a, 2) > 0) {
        (false, false) => label(0, ""),
        (true, true) if !short => format!("{at} и {every}"),
        (true, _) => at,
        (false, true) => every,
    }
}

/// Кэш Windows можно почистить вручную: есть права или служба нас слушает. Пока службу не спросили — считаем, что да.
pub(crate) fn system_ok() -> bool {
    let (svc, admin) = SVC.with(Cell::get);
    winsys::is_elevated() || svc == 0 || svc == 1 && admin
}

fn pick_model(a: Auto, which: usize) -> Pick {
    let (_, unit) = LISTS[which];
    let cur = shown(a, which);
    let v = pick_values(a, which);
    let options: Vec<slint::SharedString> = v.iter().map(|x| label(*x, unit).into()).collect();
    Pick { options: ModelRc::new(VecModel::from(options)), index: v.iter().position(|x| *x == cur).unwrap_or(0) as i32 }
}

/// Значения списка в окне. «Выкл» в нём нет: выключает переключатель.
fn pick_values(a: Auto, which: usize) -> Vec<u32> {
    choices(LISTS[which].0, shown(a, which)).into_iter().filter(|v| *v > 0).collect()
}

fn slot<'a>(a: &'a mut Areas, key: &str) -> &'a mut bool {
    match key {
        "own_ws" => &mut a.own_ws, "all_ws" => &mut a.all_ws, "file_cache" => &mut a.file_cache,
        "standby_low" => &mut a.standby_low, "registry" => &mut a.registry, _ => &mut a.combine,
    }
}

/// Строка области очистки для «Что чистить». Недоступная — с замком: отмечена она или нет, видно, а переключить нельзя.
#[derive(Debug, Clone, PartialEq)]
pub struct Row { pub key: &'static str, pub checked: bool, pub locked: bool, pub hint: &'static str }

/// Свои программы чистятся всегда; остальное — только через службу и только администратором.
pub fn area_rows(mut areas: Areas, service_ok: bool, admin: bool) -> Vec<Row> {
    AREAS.iter().map(|(key, ..)| {
        let hint = if *key == "own_ws" { "" } else if !service_ok { "Нужна служба" } else if !admin { "Только для администратора" } else { "" };
        Row { key, checked: *slot(&mut areas, key), locked: !hint.is_empty(), hint }
    }).collect()
}

fn area_model(areas: Areas, service_ok: bool, admin: bool) -> ModelRc<AreaRow> {
    let rows: Vec<AreaRow> = area_rows(areas, service_ok, admin).iter().zip(AREAS).map(|(r, (_, title, text, tier))| AreaRow {
        title: title.into(), text: text.into(), checked: r.checked, locked: r.locked, hint: r.hint.into(), tier,
    }).collect();
    ModelRc::new(VecModel::from(rows))
}

/// Режим: 0 — безопасная, 1 — глубокая, 2 — своя. Уходя со «Своей», запоминаем её.
fn pick_preset(s: &mut rustyram::settings::Settings, i: i32) {
    if s.areas.preset() == Preset::Custom { s.own_set = Some(s.areas); }
    s.areas = match (i, s.own_set) { (0, _) => Areas::quick(), (2, Some(own)) => own, _ => Areas::deep() };
}

fn preset_index(a: &Areas) -> i32 { match a.preset() { Preset::Quick => 0, Preset::Deep => 1, Preset::Custom => 2 } }

thread_local! {
    static WIN: RefCell<Option<MainWindow>> = const { RefCell::new(None) };
    /// каким был таймер, пока его не выключили
    static EVERY_WAS: Cell<u32> = const { Cell::new(30) };
    /// Фокус у окна: (сейчас, когда потеряло). Щелчок по значку сначала забирает фокус, а потом приходит сам.
    static FOCUS: Cell<(bool, Option<Instant>)> = const { Cell::new((false, None)) };
    /// Программы в списке по порядку (ключи) — чтобы строки не прыгали под мышью и после «Выгрузить лишнее».
    static SHOWN: RefCell<Vec<String>> = const { RefCell::new(vec![]) };
    /// Служба: (состояние, служба считает нас админом). Помним и без окна: иначе при каждом открытии мелькало бы «службы нет».
    static SVC: Cell<(i32, bool)> = const { Cell::new((0, false)) };
    /// когда служба чистила в последний раз
    static SVC_LAST: Cell<Option<Instant>> = const { Cell::new(None) };
    /// правила, по которым сейчас чистит служба (как она их прислала); None — не знаем
    static SVC_CFG: RefCell<Option<ServiceConfig>> = const { RefCell::new(None) };
    /// найденное обновление: с exe и SHA-256 из GitHub — иначе не предлагаем
    static PENDING: RefCell<Option<update::Release>> = const { RefCell::new(None) };
    static NOTE: RefCell<String> = const { RefCell::new(String::new()) };
    static UPDATE_STATUS: RefCell<String> = const { RefCell::new(String::new()) };
    /// ждём окно UAC и ответ службы
    static WAIT: Cell<bool> = const { Cell::new(false) };
    /// «Все программы»: порядок (0 — имя, 1 — всего, 2 — в ОЗУ, 3 — в подкачке), по возрастанию
    static SORT: Cell<(i32, bool)> = const { Cell::new((2, false)) };
    /// чип над списком: 0 — все, 1 — тяжёлые, 2 — браузеры, 3 — свёрнутые
    static CHIP: Cell<i32> = const { Cell::new(0) };
    /// раскрытые программы (ключ — имя exe строчными)
    static OPEN: RefCell<std::collections::HashSet<String>> = RefCell::new(Default::default());
}

/// «Тяжёлая» программа — от 500 МБ своей памяти.
const HEAVY: u64 = 500 * 1024 * 1024;

/// «Ваши программы»: чип, поиск по имени файла и названию, сортировка. Показываем первые `ROWS`.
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
    g
}

/// Строк в списке программ не больше: каждая — живой элемент окна, и раз в 2 с список обновляется.
const ROWS: usize = 40;

/// Подвал списка: сколько программ и памяти, а если показаны не все — как найти остальные.
fn footer(shown: usize, all: usize, procs: usize, ws: u64) -> String {
    if all > shown { return format!("Показаны {shown} из {all}, остальные найдёт поиск"); }
    format!("Программ: {shown}, {}, в памяти {}", processes(procs), frame::fmt_size(ws))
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

/// Прежние строки — на своих местах, остальные — за ними в том порядке, в каком пришли.
fn hold(g: &mut [procs::Group], keys: &[String]) {
    g.sort_by_key(|g| keys.iter().position(|k| *k == g.key).unwrap_or(usize::MAX));
}

/// Самые большие программы для главной. `held` — прежние строки, если менять порядок сейчас нельзя.
pub fn top(mut g: Vec<procs::Group>, held: Option<&[String]>) -> Vec<procs::Group> {
    g.sort_by_key(|g| std::cmp::Reverse(g.ws));
    if let Some(keys) = held { hold(&mut g, keys); }
    g.truncate(TOP);
    g
}

/// Щелчок по значку: окно на виду — закрыть, иначе открыть или поднять. `lost` — сколько назад оно потеряло фокус.
fn click_closes(focused: bool, lost: Option<Duration>, minimized: bool) -> bool {
    !minimized && (focused || lost.is_some_and(|t| t < Duration::from_millis(400)))
}

fn win() -> Option<MainWindow> { WIN.with(|w| w.borrow().as_ref().map(|w| w.clone_strong())) }

/// Окно впереди остальных: итог очистки увидят в нём.
pub fn in_front() -> bool { win().is_some_and(|w| !w.window().is_minimized()) && FOCUS.with(Cell::get).0 }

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
            FOCUS.with(|f| f.set((false, None)));
            NOTE.with(|n| n.borrow_mut().clear());
            w
        }
    };
    w.global::<Theme>().set_win10(winsys::is_win10());
    w.global::<Theme>().set_shield(frame::shield());
    w.global::<Cfg>().set_page(page);
    fill(app, &w);
    check_service(false);
    let _ = w.show();
    frame::round(w.window());
    w.window().set_minimized(false);
    frame::to_front(w.window());
}

/// Крестик прячет окно, а программа остаётся. Говорим об этом один раз: кто-то решит, что вышел.
fn closed_by_user() {
    close();
    app::APP.with(|a| if let Some(a) = a.borrow().as_ref() {
        if std::mem::replace(&mut a.borrow_mut().settings.tray_told, true) { return; }
        let _ = a.borrow().settings.save();
        crate::tray::toast("RustyRAM осталась в трее", "Она следит за памятью. Выйти можно из меню значка.");
    });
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
    w.window().on_close_requested(|| { closed_by_user(); slint::CloseRequestResponse::HideWindow });
    w.window().on_winit_window_event(|_, e| {
        if let WindowEvent::Focused(on) = e { FOCUS.with(|f| f.set((*on, (!on).then(Instant::now)))); }
        EventResult::Propagate
    });
    let a = app.clone();
    let cfg = w.global::<Cfg>();
    cfg.on_page_changed(move || { SHOWN.with(|s| s.borrow_mut().clear()); if let Some(w) = win() { fill(&a, &w); } });
    cfg.on_close(closed_by_user);
    cfg.on_minimize(|| if let Some(w) = win() { w.window().set_minimized(true); });
    cfg.on_drag(|| if let Some(w) = win() { let _ = w.window().with_winit_window(|w| w.drag_window()); });
    cfg.on_sort_procs(|key| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() {
        // тот же столбец — обратный порядок; новый: имя по алфавиту, числа — от больших
        SORT.with(|s| { let (k, asc) = s.get(); s.set(if k == key { (key, !asc) } else { (key, key == 0) }); });
        reorder(a);
    }));
    cfg.on_filter_procs(|| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() { reorder(a) }));
    cfg.on_trim(|pid| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() { app::trim(a, pid as u32) }));
    cfg.on_trim_group(|key| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() { app::trim_group(a, &key) }));
    cfg.on_set_chip(|i| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() { CHIP.with(|c| c.set(i)); reorder(a); }));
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
    cfg.on_set_timer(|on| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() {
        { let mut s = a.borrow_mut(); let auto = s.settings.auto; s.settings.auto = picked(auto, 2, if on { shown(auto, 2) } else { 0 }); s.apply_auto(); }
        rules_changed(a);
    }));
    cfg.on_remove_service(|| elevated("--uninstall-service".into()));
    cfg.on_apply_service(|| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() { push_rules(a) }));
    cfg.on_clean_now(with_app(app::start_clean));
    cfg.on_clean_own(with_app(app::start_clean_own));
    cfg.on_set_preset(|i| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() {
        pick_preset(&mut a.borrow_mut().settings, i);
        rules_changed(a);
    }));
    cfg.on_toggle_area(|i| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() {
        { let mut s = a.borrow_mut(); let v = slot(&mut s.settings.areas, AREAS[i as usize].0); *v = !*v; if s.settings.areas.preset() == Preset::Custom { s.settings.own_set = Some(s.settings.areas); } }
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
            if let Some(v) = pick_values(auto, which as usize).get(i as usize) { s.settings.auto = picked(auto, which as usize, *v); }
            s.apply_auto();
        }
        rules_changed(a);
    }));
    cfg.on_hotkey_key(|text, ctrl, alt, shift, meta| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() {
        match rustyram::hotkey::from_key(&text, ctrl, alt, shift, meta) {
            Ok(k) => set_hotkey(a, k),
            Err(why) => if let Some(w) = win() { w.global::<Cfg>().set_hotkey_error(why.into()); },
        }
    }));
    cfg.on_hotkey_clear(|| app::APP.with(|a| if let Some(a) = a.borrow().as_ref() { set_hotkey(a, String::new()) }));
    let a = app.clone();
    cfg.on_hotkey_cancel(move || if let Some(w) = win() { w.global::<Cfg>().set_hotkey_error(a.borrow().hotkey_error.as_str().into()) });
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
                r => {
                    rustyram::applog::log(&format!("правила службе: {r:?}"));
                    "Служба не приняла правила, повторите".into()
                }
            };
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(w) = win() { w.global::<Cfg>().set_svc_note(note.into()); }
                check_service(false);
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
    cfg.set_svc_wait(WAIT.with(Cell::get));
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
    cfg.set_timer(current(s.auto, 2) > 0);
    cfg.set_auto_on(s.auto.enabled);
    cfg.set_auto_text(auto_text(s.auto, false).into());
    cfg.set_has_battery(winsys::has_battery());
    cfg.set_has_own(s.own_set.is_some());
    cfg.set_own_on(s.areas.own_ws);
    cfg.set_any_area(s.areas != Areas::default());
    let svc_cfg = SVC_CFG.with(|c| c.borrow().clone());
    cfg.set_svc_rules(svc_cfg.as_ref().map(|c| auto_text(c.auto, false)).unwrap_or_default().into());
    cfg.set_svc_dirty(svc == 1 && svc_cfg.is_some_and(|c| !same_rules(&c, &s.service_config())));
    tray_previews(w, s.appearance);
    // с правами администратора чистим системное и без службы; пока службу не спросили — не пугаем
    let system = system_ok();
    cfg.set_system(system);
    cfg.set_stuck(!system && s.areas.only_system());
    // автоочистку ведёт служба, а без неё — мы сами; и нам может быть нечего чистить
    cfg.set_auto_idle(!elevated && matches!(svc, 2 | 4 | 7) && s.areas.for_auto().only_system());
    cfg.set_areas(area_model(s.areas, svc <= 1 || elevated, system));
    cfg.set_picks(picks(s.auto));
    cfg.set_fullscreen(s.pause_in_fullscreen);
    cfg.set_hotkey(s.hotkey.as_str().into());
    cfg.set_hotkey_error(app.borrow().hotkey_error.as_str().into());
    cfg.set_notify(s.notify);
    cfg.set_autostart(winsys::autostart_on());
    cfg.set_server(winsys::is_server());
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
    cfg.set_used_gb(gib(st.used()));
    cfg.set_total_gb(trayicon::gb(st.total).into());
    cfg.set_has_swap(st.swap_total > 0);
    cfg.set_swap(usage(st.swap, st.swap_total));
    cfg.set_commit(usage(st.commit, st.commit_limit));
    // у кэша своего предела нет: доля — от всей памяти
    cfg.set_cache(Usage { text: frame::fmt_size(st.cache).into(), free: "".into(), ..usage(st.cache, st.total) });
}

fn gib(bytes: u64) -> f32 { bytes as f32 / (1u64 << 30) as f32 }

/// Сколько секунд итог очистки стоит под полосой; потом он уходит вниз окна: «5 мин назад».
const FRESH: Duration = Duration::from_secs(15);

/// Итог очистки под полосой: текст и вид (1 — всё вышло, 2 — не всё, 3 — лишнего не было).
pub(crate) fn verdict(c: &app::LastClean) -> (String, i32) {
    let freed = frame::fmt_size(c.freed);
    match (c.whole, c.freed >= 1 << 20) {
        (true, true) => (format!("Освобождено {freed}"), 1),
        (true, false) => ("Лишнего не нашлось".into(), 3),
        (false, true) => (format!("Освобождено {freed}, но не всё"), 2),
        (false, false) => ("Очистить не получилось".into(), 2),
    }
}

/// Обновить строки на месте: замена всей модели пересоздала бы их и сбросила фокус, подсветку и движение.
/// Строк стало больше или меньше (раскрыли программу) — меняем только середину, которая отличается.
fn sync(old: ModelRc<ProcItem>, rows: Vec<ProcItem>) -> ModelRc<ProcItem> {
    let Some(v) = old.as_any().downcast_ref::<VecModel<ProcItem>>() else { return ModelRc::new(VecModel::from(rows)) };
    let same = |a: &ProcItem, b: &ProcItem| a.key == b.key && a.child == b.child && (!a.child || a.pid == b.pid);
    if v.row_count() != rows.len() {
        let was: Vec<ProcItem> = v.iter().collect();
        let head = was.iter().zip(&rows).take_while(|(a, b)| same(a, b)).count();
        let tail = was[head..].iter().rev().zip(rows[head..].iter().rev()).take_while(|(a, b)| same(a, b)).count();
        for _ in head..was.len() - tail { v.remove(head); }
        for (i, r) in rows[head..rows.len() - tail].iter().enumerate() { v.insert(head + i, r.clone()); }
    }
    for (i, r) in rows.into_iter().enumerate() { if v.row_data(i).as_ref() != Some(&r) { v.set_row_data(i, r); } }
    old
}

/// Число справа: то, по чему список упорядочен (1 — всего, 3 — в подкачке, иначе в памяти), и остальные — словами.
fn sizes(private: u64, ws: u64, swapped: u64, sort: i32) -> (String, String) {
    let [all, ram, swap] = [private, ws, swapped].map(frame::fmt_size);
    match sort {
        1 => (all, format!("в памяти {ram}, в подкачке {swap}")),
        3 => (swap, format!("всего {all}, в памяти {ram}")),
        _ => (ram, format!("всего {all}, в подкачке {swap}")),
    }
}

/// Строка программы целиком.
fn item(a: &app::App, g: &procs::Group, expanded: bool, sort: i32) -> ProcItem {
    let (size, rest) = sizes(g.private, g.ws, g.swapped(), sort);
    let first = g.procs[0].pid;
    let (badge, badge_ok) = a.badge(first);
    ProcItem {
        pid: first as i32, key: g.key.as_str().into(), name: frame::proc_name(&g.name, &g.path).into(), count: g.procs.len() as i32, child: false, expanded,
        excluded: a.settings.exclude.contains(&g.key),
        leak: g.procs.iter().any(|p| a.leaks.contains(&p.pid)),
        size: size.into(), info: format!("{}, {rest}", processes(g.procs.len())).into(),
        badge: badge.into(), badge_ok, icon: frame::proc_icon(&g.path),
    }
}

/// Строка одного процесса раскрытой программы.
fn child(a: &app::App, g: &procs::Group, p: &procs::Proc, sort: i32) -> ProcItem {
    let (size, info) = sizes(p.private, p.ws, p.swapped(), sort);
    let (badge, badge_ok) = a.badge(p.pid);
    ProcItem {
        pid: p.pid as i32, key: g.key.as_str().into(), name: format!("PID {}", p.pid).into(), count: 1, child: true, expanded: false,
        excluded: false, leak: a.leaks.contains(&p.pid),
        size: size.into(), info: info.into(),
        badge: badge.into(), badge_ok, icon: Default::default(),
    }
}

/// Список упорядочили или отобрали заново: прежние места строк больше не держим.
fn reorder(app: &Shared) {
    SHOWN.with(|s| s.borrow_mut().clear());
    refresh(app);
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
    cfg.set_svc_last(SVC_LAST.with(Cell::get).map(|t| frame::ago(t.elapsed().as_secs())).unwrap_or_default().into());
    let (freed, ago) = a.last_clean_text();
    cfg.set_last_freed(freed.into());
    cfg.set_last_ago(ago.into());
    let fresh = a.last_clean.filter(|c| c.at.elapsed() < FRESH);
    let (text, kind) = fresh.as_ref().map(verdict).unwrap_or_default();
    cfg.set_result(text.into());
    cfg.set_result_kind(kind);
    // «было» — только если стало заметно меньше
    let was = fresh.map(|c| c.was).filter(|w| *w > st.used() + (100 << 20)).unwrap_or(0);
    cfg.set_was_share(usage(was, st.total).share);
    cfg.set_was_text(format!("{}\u{a0}ГБ", trayicon::gb(was)).into());
    let est = a.settings.est_mb[preset_index(&a.settings.areas) as usize];
    cfg.set_est_share(if st.total == 0 { 0.0 } else { ((est << 20) as f32 / st.total as f32).min(st.used() as f32 / st.total as f32 * 0.8) });
    let (svc, admin) = SVC.with(Cell::get);
    let note = NOTE.with(|n| n.borrow().clone());
    cfg.set_note_bad(!note.is_empty());
    cfg.set_clean_note(if !note.is_empty() { note } else { hint(svc, admin, a.settings.areas, winsys::is_elevated()).to_string() }.into());
    match cfg.get_page() {
        Page::Main => {
            let list = SHOWN.with(|s| {
                let mut s = s.borrow_mut();
                let g = procs::groups(&procs::own());
                // раскрытая, только что поджатая или под мышью — остаётся на месте
                let marked = g.iter().any(|g| s.contains(&g.key) && (cfg.get_open_top() == g.key.as_str() || !a.badge(g.procs[0].pid).0.is_empty()));
                let list = top(g, (marked || cfg.get_list_hover()).then_some(s.as_slice()));
                *s = list.iter().map(|g| g.key.clone()).collect();
                list
            });
            cfg.set_top(sync(cfg.get_top(), list.iter().map(|g| item(&a, g, false, 2)).collect()));
        }
        Page::Memory => {
            let (line, area) = rustyram::history::graph_path(&a.hist.values(), a.hist.cap(), 308.0, 64.0);
            cfg.set_line(line.into());
            cfg.set_area(area.into());
            cfg.set_times(ModelRc::new(VecModel::from(chart_times(winsys::local_minutes()))));
            cfg.set_hist_short(a.hist.values().len() < a.hist.cap());
        }
        Page::Programs => {
            let (key, asc) = SORT.with(Cell::get);
            let chip = CHIP.with(Cell::get);
            let windows = if chip == 3 { procs::window_pids() } else { Default::default() };
            let own = procs::own();
            let mut list = proc_list(&own, &cfg.get_search(), chip, key, asc, &windows);
            let all = list.len();
            list.truncate(ROWS);
            SHOWN.with(|s| {
                let mut s = s.borrow_mut();
                // раскрыли — строки стоят: иначе под фокусом клавиатуры оказалась бы кнопка другой программы
                if cfg.get_list_hover() || OPEN.with(|o| list.iter().any(|g| o.borrow().contains(&g.key))) { hold(&mut list, &s); }
                *s = list.iter().map(|g| g.key.clone()).collect();
            });
            let in_ram: u64 = list.iter().map(|g| g.ws).sum();
            let n: usize = list.iter().map(|g| g.procs.len()).sum();
            cfg.set_proc_sort(key);
            cfg.set_proc_asc(asc);
            cfg.set_chip(chip);
            cfg.set_proc_footer(footer(list.len(), all, n, in_ram).into());
            let mine: u64 = own.iter().map(|p| p.ws).sum();
            cfg.set_proc_rest(frame::fmt_size(st.used().saturating_sub(mine)).into());
            let rows = OPEN.with(|o| {
                let open = o.borrow();
                list.iter().flat_map(|g| {
                    let expanded = open.contains(&g.key);
                    let children = if expanded && g.procs.len() > 1 { g.procs.as_slice() } else { &[] };
                    std::iter::once(item(&a, g, expanded, key)).chain(children.iter().map(|p| child(&a, g, p, key))).collect::<Vec<_>>()
                }).collect()
            });
            cfg.set_procs(sync(cfg.get_procs(), rows));
        }
        _ => {}
    }
}

/// Подсказка вместо пояснения к режиму: что из отмеченного при нынешней службе и правах не почистится.
/// (Когда не почистится ничего, вместо кнопки стоит объяснение — `stuck`.)
fn hint(svc: i32, admin: bool, areas: Areas, elevated: bool) -> &'static str {
    if areas == Areas::default() { return "Ничего не отмечено"; }
    if elevated || !areas.needs_service() { return ""; }
    match svc {
        2 | 4 | 7 => "Только программы, на миг подтормозят",
        3 => "Служба устарела, кэш не очистится",
        6 => "Служба новее, обновите RustyRAM",
        1 if !admin => "Кэш чистит служба, вы — программы",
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
        if winsys::autostart_on() != cfg.get_autostart() {
            s.autostart = cfg.get_autostart();
            let _ = winsys::set_autostart(s.autostart);
        }
        a.apply_auto();
    }
    rules_changed(app);
}

/// Состояние службы узнала проверка раз в минуту.
pub fn set_service(app: &Shared, svc: i32, admin: bool, last: Option<u64>) {
    set_last(last);
    if SVC.with(|c| c.replace((svc, admin))) != (svc, admin) && let Some(w) = win() { fill(app, &w); }
}

/// Когда служба чистила: помним момент, а не «сколько назад», — ответ стареет.
fn set_last(ago_s: Option<u64>) { SVC_LAST.with(|c| c.set(ago_s.and_then(|s| Instant::now().checked_sub(Duration::from_secs(s))))); }

/// Служба: состояние и (если работает) её настройки — в фоне. `done` — это конец ожидания UAC.
fn check_service(done: bool) {
    std::thread::spawn(move || {
        let (svc, admin) = app::service_state();
        let cfg = if svc == 1 {
            Conn::open(TIMEOUT).ok().and_then(|mut c| match c.call(Request::GetConfig) { Ok(Response::Config { cfg }) => Some(cfg), _ => None })
        } else { None };
        let last = if matches!(svc, 1 | 3 | 6) { app::service_last() } else { None };
        let _ = slint::invoke_from_event_loop(move || {
            set_last(last);
            SVC.with(|c| c.set((svc, admin)));
            if done { WAIT.with(|c| c.set(false)); }
            let Some(w) = win() else { return };
            SVC_CFG.with(|c| *c.borrow_mut() = cfg);
            app::APP.with(|a| if let Some(a) = a.borrow().as_ref() { fill(a, &w) });
        });
    });
}

/// Установить/удалить службу или отдать ей правила: себя же с ключом через UAC, потом — спросить службу заново.
fn elevated(arg: String) {
    if WAIT.with(|c| c.replace(true)) { return; } // окно UAC уже открыто
    // какая кнопка ждёт: 1 — починить, 2 — передать правила, 3 — удалить
    let act = match arg.split(' ').next() { Some("--svc-config") => 2, Some("--uninstall-service") => 3, _ => 1 };
    if let Some(w) = win() { w.global::<Cfg>().set_svc_act(act); w.global::<Cfg>().set_svc_wait(true); w.global::<Cfg>().set_svc_note("".into()); }
    std::thread::spawn(move || {
        let r = std::env::current_exe().ok().and_then(|exe| winsys::run_elevated(&exe, &arg));
        let _ = slint::invoke_from_event_loop(move || {
            let note = match r {
                Some(0) => "",
                None => "Отменено в окне Windows",
                Some(_) => "Не получилось, причина в журнале службы",
            };
            if let Some(w) = win() { w.global::<Cfg>().set_svc_note(note.into()); }
            check_service(true);
        });
    });
}

/// Настройки ждут UAC: 1 — перезапуск с правами, 2 — запуск без вопросов, 3 — установка; 0 — дождались, `note` — чем кончилось.
pub fn app_wait(what: i32, note: &str) {
    let Some(w) = win() else { return };
    let c = w.global::<Cfg>();
    if what > 0 { c.set_app_act(what); }
    c.set_app_wait(what > 0);
    c.set_app_note(note.into());
}

/// Итог проверки обновлений: строкой в «О программе» (и запомнить — окно могут открыть позже).
fn set_update(text: String, busy: bool) {
    UPDATE_STATUS.with(|u| *u.borrow_mut() = text.clone());
    crate::tray::set_new_version(PENDING.with(|p| p.borrow().as_ref().map(|r| r.version.clone()).unwrap_or_default()));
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
        "Скачается, проверится и перезапустится сама".into()
    } else {
        format!("Вышла версия {v}, но проверяемого файла в ней нет. Скачайте её со страницы GitHub")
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
                Err(e) => {
                    rustyram::applog::log(&format!("проверка обновлений: {e}"));
                    "Не удалось проверить: нет связи с GitHub. Проверьте интернет и повторите.".into()
                }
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
                crate::tray::toast_to(&format!("Вышла RustyRAM {v}"), "Щёлкните, чтобы посмотреть и обновить", Page::About);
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
                    None => Err(crate::install::NO_UAC.into()),
                    Some(_) => Err("подробности — в журнале службы".into()),
                };
            }
            let (url, digest) = (rel.exe_url.ok_or("нет exe")?, rel.digest.ok_or("нет SHA-256")?);
            let mut told = 0;
            let bytes = update::https_get(&url, |got, all| {
                let pct = (got * 100).checked_div(all).unwrap_or(0);
                if pct >= told + 5 {
                    told = pct;
                    let _ = slint::invoke_from_event_loop(move || set_update(format!("Загрузка обновления: {pct} %"), true));
                }
            })?;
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

    const SHOTS: [(&str, Page, u32); 9] = [("main", Page::Main, 760), ("auto", Page::Auto, 860), ("programs", Page::Programs, 760), ("settings", Page::Settings, 1500), ("areas", Page::Areas, 760),
        ("memory", Page::Memory, 760), ("about", Page::About, 760), ("small", Page::Main, 480), ("noswap", Page::Main, 760)];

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
        c.set_version(env!("CARGO_PKG_VERSION").into());
        show_memory(&c, &mem::Status { total: 15667 * MB, avail: 4915 * MB, load_pct: 69, commit: 14540 * MB, commit_limit: 32256 * MB, cache: 2253 * MB, swap: 1126 * MB, swap_total: 3994 * MB });
        let mut ring = rustyram::history::Ring::new(1800);
        for i in 0..1800 { ring.push((60.0 + 15.0 * (i as f32 / 120.0).sin()) as u8); }
        let (line, area) = rustyram::history::graph_path(&ring.values(), 1800, 308.0, 64.0);
        c.set_line(line.into()); c.set_area(area.into());
        c.set_times(ModelRc::new(VecModel::from(chart_times(15 * 60 + 50))));
        let windir = std::env::var("SystemRoot").unwrap_or(r"C:\Windows".into());
        let row = |name: &str, count, mb: u64, exe: &str| ProcItem {
            pid: 1, key: name.to_lowercase().into(), name: name.into(), count, size: frame::fmt_size(mb * MB).into(), info: format!("{}, всего {}, в подкачке {}", processes(count as usize), frame::fmt_size(mb * 2 * MB), frame::fmt_size(mb * MB)).into(),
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
        c.set_svc(1); c.set_svc_last("12\u{a0}мин назад".into()); c.set_svc_rules(auto_text(Auto::default(), false).into()); c.set_auto_text(auto_text(Auto::default(), false).into()); c.set_own_on(true); c.set_preset(1);
        c.set_svc_log(r"C:\ProgramData\RustyRAM\service.log".into());
        c.set_estimate("~1,8 ГБ".into()); c.set_freed_text("17 ГБ".into()); c.set_est_share(0.12); c.set_timer(true); c.set_proc_rest("6,3 ГБ".into()); c.set_threshold(90); c.set_battery(true); c.set_fullscreen(true); c.set_autostart(true);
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
                if name == "noswap" { c.set_has_swap(false); c.set_svc(2); c.set_clean_note(hint(2, false, Areas::deep(), false).into()); }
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

    const H: u32 = SIZE.1 as u32;
    fn draw() -> Vec<[u8; 4]> { crate::test_ui::render(400, H) }
    fn save(name: &str, px: &[[u8; 4]]) { crate::test_ui::save_bmp(&format!("{}/target/win-{name}.bmp", env!("CARGO_MANIFEST_DIR")), 400, H, px); }

    /// Окно, которым управляют мышью и клавишами; журнал — что оно попросило сделать.
    struct Driver { w: MainWindow, log: std::rc::Rc<RefCell<Vec<String>>> }
    impl Driver {
        fn new(page: Page) -> Driver {
            crate::test_ui::init();
            let w = sample(true);
            let c = w.global::<Cfg>();
            let log = std::rc::Rc::new(RefCell::new(vec![]));
            macro_rules! log { ($f:ident $(, $a:ident)*) => { let l = log.clone(); c.$f(move |$($a),*| { #[allow(unused_mut)] let mut s = stringify!($f)[3..].to_string(); $(s += &format!(" {}", $a);)* l.borrow_mut().push(s); }); } }
            log!(on_trim_group, k); log!(on_trim, k); log!(on_toggle_exclude, k); log!(on_toggle_group, k); log!(on_pick, a, b);
            log!(on_clean_now); log!(on_clean_own); log!(on_install); log!(on_set_preset, i); log!(on_set_threshold, v); log!(on_set_timer, v);
            log!(on_set_chip, i); log!(on_sort_procs, i); log!(on_filter_procs); log!(on_toggle_area, i); log!(on_minimize); log!(on_close);
            log!(on_remove_service); log!(on_apply_service); log!(on_hotkey_key, k, c, a, s, m); log!(on_hotkey_clear); log!(on_hotkey_cancel);
            w.show().unwrap();
            w.window().set_size(slint::PhysicalSize::new(400, H));
            c.set_page(page);
            draw();
            Driver { w, log }
        }
        fn cfg(&self) -> Cfg<'_> { self.w.global::<Cfg>() }
        fn took(&self) -> Vec<String> { std::mem::take(&mut *self.log.borrow_mut()) }
        fn send(&self, e: slint::platform::WindowEvent) { self.w.window().dispatch_event(e); }
        fn text(&self, t: slint::SharedString) {
            self.send(slint::platform::WindowEvent::KeyPressed { text: t.clone() });
            self.send(slint::platform::WindowEvent::KeyReleased { text: t });
            draw();
        }
        fn key(&self, k: slint::platform::Key) { self.text(k.into()); }
        fn tab(&self, n: usize) { for _ in 0..n { self.key(slint::platform::Key::Tab); } }
        fn point(&self, x: f32, y: f32) { self.send(slint::platform::WindowEvent::PointerMoved { position: slint::LogicalPosition::new(x, y) }); }
        fn press(&self, x: f32, y: f32) {
            self.point(x, y);
            draw();
            self.send(slint::platform::WindowEvent::PointerPressed { position: slint::LogicalPosition::new(x, y), button: slint::platform::PointerEventButton::Left });
        }
        fn click(&self, x: f32, y: f32) {
            self.press(x, y);
            self.send(slint::platform::WindowEvent::PointerReleased { position: slint::LogicalPosition::new(x, y), button: slint::platform::PointerEventButton::Left });
            draw();
        }
        fn wheel(&self, dy: f32) {
            self.send(slint::platform::WindowEvent::PointerScrolled { position: slint::LogicalPosition::new(200.0, 400.0), delta_x: 0.0, delta_y: dy });
            crate::test_ui::pass(1000);
            draw();
        }
    }
    use slint::platform::Key;

    fn new_version() -> update::Release {
        update::Release { version: "0.6.1".into(), exe_url: Some("https://example.com/a.exe".into()), digest: Some("0".into()) }
    }

    /// Состояния главной и остальных страниц — в target/win-*.bmp; заодно: они отличаются от обычного дня.
    #[test]
    fn states_render() {
        let d = Driver::new(Page::Main);
        let c = d.cfg();
        let normal = draw();
        let shot = |name: &str| { let px = draw(); save(name, &px); assert!(px != normal, "{name} не отличить от обычного дня"); px };
        c.set_level(1); let warn = shot("warn");
        c.set_level(2); assert!(shot("danger") != warn);
        c.set_level(0);
        show_memory(&c, &mem::Status { total: 15667 << 20, avail: 7372 << 20, load_pct: 53, commit: 1, commit_limit: 2, cache: 480 << 20, swap: 1126 << 20, swap_total: 3994 << 20 });
        c.set_was_share(0.69); c.set_was_text("10,5\u{a0}ГБ".into());
        c.set_result("Освобождено 2,4\u{a0}ГБ".into()); c.set_result_kind(1); shot("cleaned");
        c.set_result("Освобождено 2,4\u{a0}ГБ, но не всё".into()); c.set_result_kind(2); c.set_clean_note("Не очистилось: Список ожидания с низким приоритетом, Кэш реестра. Попробуйте ещё раз".into()); c.set_note_bad(true); shot("partly");
        c.set_result_kind(0); c.set_note_bad(false); c.set_clean_note("".into());
        c.set_busy(true); shot("busy"); c.set_busy(false);
        c.set_svc(2); c.set_stuck(true); c.set_system(false); c.set_auto_idle(true); shot("stuck");
        c.set_svc_wait(true); shot("stuck-wait"); c.set_svc_wait(false); c.set_svc_note("Отменено".into()); shot("stuck-denied");
        c.set_svc(1); c.set_auto_idle(false); c.set_svc_note("".into()); shot("stuck-user");
        c.set_svc(2); c.set_areas(area_model(Areas::deep(), false, false)); c.set_page(Page::Areas); shot("areas-locked");
        c.set_page(Page::Auto); c.set_system(false); c.set_svc_note("Отменено в окне Windows".into()); shot("auto-none"); c.set_svc_note("".into());
        c.set_svc(1); c.set_admin_member(false); shot("auto-viewer"); c.set_admin_member(true);
        c.set_svc(7); c.set_svc_note("Не получилось, причина в журнале службы".into()); c.set_page(Page::Main); c.set_stuck(false); c.set_update_ready("0.7.1".into()); shot("failed");
        c.set_svc_note("".into()); c.set_update_ready("".into()); c.set_svc(1);
        let t = d.w.global::<Theme>();
        let rgb = slint::Color::from_rgb_u8;
        t.set_hc_back(rgb(0, 0, 0)); t.set_hc_text(rgb(255, 255, 255)); t.set_hc_fill(rgb(0x1a, 0xeb, 0xff)); t.set_hc_on(rgb(0, 0, 0)); t.set_hc_link(rgb(255, 255, 0)); t.set_contrast(true);
        shot("contrast"); t.set_contrast(false);
        c.set_page(Page::Programs); c.set_procs(Default::default()); c.set_search("zzz".into()); shot("programs-empty");
        c.set_page(Page::About); c.set_update_ready("0.6.1".into()); c.set_update_status(offer(new_version()).into()); shot("about-update");
        c.set_page(Page::Settings); c.set_hotkey_error("Ctrl+F1 занято другой программой".into()); c.set_svc(7); c.set_can_install(true); c.set_svc_dirty(true);
        d.w.set_fit_height(1800.0); d.w.window().set_size(slint::PhysicalSize::new(400, 1800));
        crate::test_ui::save_bmp(&format!("{}/target/win-settings-bad.bmp", env!("CARGO_MANIFEST_DIR")), 400, 1800, &crate::test_ui::render(400, 1800));
    }

    /// Нажатие на строку раскрывает программу, кнопки внутри — для неё; второе нажатие закрывает.
    #[test]
    fn program_row_opens() {
        let d = Driver::new(Page::Main);
        d.click(100.0, 427.0);
        assert_eq!(d.cfg().get_open_top(), "проводник");
        assert!(d.cfg().get_list_hover(), "мышь над списком — порядок держим");
        save("opened", &draw());
        for x in (60..340).step_by(12) { d.click(x as f32, 487.0); }
        let seen: std::collections::BTreeSet<String> = d.took().into_iter().collect();
        assert_eq!(seen.into_iter().collect::<Vec<_>>(), ["toggle_exclude проводник", "trim_group проводник"]);
        d.click(100.0, 427.0);
        assert_eq!(d.cfg().get_open_top(), "");
        d.point(100.0, 60.0);
        assert!(!d.cfg().get_list_hover());
    }

    /// Всё на главной достаётся клавишей Tab, а «Свернуть» и «Закрыть» её не занимают.
    #[test]
    fn keyboard_reaches_everything() {
        let at = |n: usize| {
            let d = Driver::new(Page::Main);
            d.tab(n);
            d.key(Key::Return);
            if d.cfg().get_page() != Page::Main { return format!("{:?}", d.cfg().get_page()); }
            if d.cfg().get_open_top() != "" { return format!("открыть {}", d.cfg().get_open_top()); }
            d.took().join(",")
        };
        let seen: Vec<String> = (1..=9).map(at).collect();
        assert_eq!(seen, ["Settings", "Memory", "", "Areas", "clean_now", "Programs", "открыть microsoft edge", "открыть проводник", "открыть windows powershell"]);
        // режим — один Tab, внутри стрелками
        let d = Driver::new(Page::Main);
        d.tab(3); d.key(Key::LeftArrow); d.key(Key::RightArrow);
        assert_eq!(d.took(), ["set_preset 0"], "справа от «Глубокой» ничего нет");
        // раскрыли — действия идут следом
        let d = Driver::new(Page::Main);
        d.tab(7); d.key(Key::Return); d.tab(1); d.key(Key::Return); d.tab(1); d.key(Key::Space);
        assert_eq!(d.took(), ["trim_group microsoft edge", "toggle_exclude microsoft edge"]);
    }

    /// Список порога — с клавиатуры: открыть, выбрать, передумать; и мышью.
    #[test]
    fn dropdown_by_keyboard() {
        let d = Driver::new(Page::Main);
        let n = pick_values(Auto::default(), 0).iter().position(|v| *v == 90).unwrap() as i32;
        d.tab(13); // после пяти программ
        d.key(Key::Return); save("list", &draw());
        d.key(Key::UpArrow); d.key(Key::UpArrow); d.key(Key::Return);
        assert_eq!(d.took(), [format!("pick 0 {}", n - 2)]);
        d.key(Key::DownArrow); d.key(Key::Home); d.key(Key::Return);
        assert_eq!(d.took(), ["pick 0 0"], "фокус вернулся на поле, оно открылось снова");
        d.key(Key::Space); d.key(Key::UpArrow); d.key(Key::Escape);
        assert!(d.took().is_empty(), "Esc закрывает список, а не окно, и ничего не меняет");
        d.click(293.0, 613.0);
        d.key(Key::End); d.key(Key::Return);
        assert_eq!(d.took().len(), 1, "мышью открыли, клавишами выбрали");
    }

    /// Поиск: текст в поле и отбор — одно и то же, крестик очищает, в новом окне поиск пустой.
    #[test]
    fn search_is_what_the_field_says() {
        let d = Driver::new(Page::Programs);
        d.click(200.0, 66.0);
        for ch in ["e", "d"] { d.text(ch.into()); }
        assert_eq!((d.cfg().get_search().as_str(), d.took().len()), ("ed", 2));
        d.cfg().invoke_go(Page::Main); draw();
        d.cfg().invoke_go(Page::Programs); draw();
        assert_eq!(d.cfg().get_search(), "ed", "вернулись — текст на месте вместе с отбором");
        d.click(400.0 - 21.0 - 17.0, 66.0);
        assert_eq!((d.cfg().get_search().as_str(), d.took().len()), ("", 1));
        assert_eq!(sample(true).global::<Cfg>().get_search(), "");
    }

    /// Открыли список — можно сразу печатать; первый Esc очищает поиск, второй уводит.
    #[test]
    fn search_is_ready_to_type() {
        let d = Driver::new(Page::Main);
        d.cfg().invoke_go(Page::Programs); draw(); crate::test_ui::pass(1000); draw();
        d.text("e".into());
        assert_eq!(d.cfg().get_search(), "e");
        d.key(Key::Escape);
        assert_eq!((d.cfg().get_search().as_str(), d.cfg().get_page()), ("", Page::Programs));
        d.key(Key::Escape);
        assert_eq!(d.cfg().get_page(), Page::Main);
    }

    /// Из «Что чистить» и «О программе» возвращаемся туда, откуда пришли, и на то же место прокрутки.
    #[test]
    fn back_returns_to_the_same_place() {
        let d = Driver::new(Page::Main);
        d.click(282.0, 22.0);
        assert_eq!(d.cfg().get_page(), Page::Settings);
        d.point(5.0, 400.0);
        let top = draw();
        d.wheel(-300.0);
        d.point(5.0, 60.0);
        let scrolled = draw();
        assert!(top != scrolled, "страница прокрутилась");
        for page in [Page::Areas, Page::About] {
            d.cfg().invoke_go(page); draw();
            d.key(Key::Escape);
            assert_eq!(d.cfg().get_page(), Page::Settings);
            assert!(draw() == scrolled, "после {page:?} прокрутка сбилась");
        }
        d.key(Key::Escape);
        assert_eq!(d.cfg().get_page(), Page::Main);
        d.cfg().invoke_go(Page::About); draw();
        d.key(Key::Escape);
        assert_eq!(d.cfg().get_page(), Page::Main, "«О программе» открыли с главной");
        d.key(Key::Escape);
        assert_eq!(d.took(), ["close"], "Esc на главной закрывает окно");
    }

    /// Отклик виден в ту же секунду, как нажали, а не когда доиграет переход.
    #[test]
    fn press_is_visible_at_once() {
        let d = Driver::new(Page::Main);
        d.w.global::<Theme>().set_motion(true);
        for (name, x, y) in [("ссылка", 335.0, 121.0), ("Очистить", 200.0, 306.0), ("шестерёнка", 282.0, 22.0), ("строка", 100.0, 463.0), ("режим", 110.0, 231.0), ("список", 293.0, 613.0), ("переключатель", 359.0, 613.0)] {
            d.point(x, y);
            draw(); crate::test_ui::pass(1000);
            let hover = draw();
            d.press(x, y);
            let down = draw();
            let most = hover.iter().zip(&down).map(|(a, b)| (0..3).map(|i| a[i].abs_diff(b[i])).max().unwrap()).max().unwrap();
            assert!(most >= 12, "{name}: нажатие не видно ({most} из 255)");
            d.point(5.0, 680.0);
            d.send(slint::platform::WindowEvent::PointerReleased { position: slint::LogicalPosition::new(5.0, 680.0), button: slint::platform::PointerEventButton::Left });
            crate::test_ui::pass(1000);
        }
        assert!(d.took().is_empty(), "увели мышь в сторону — ничего не нажалось");
    }

    /// Страница приезжает и уезжает; передумали на полпути — едет назад с того же места.
    #[test]
    fn pages_slide_and_turn_back() {
        let d = Driver::new(Page::Main);
        d.w.global::<Theme>().set_motion(true);
        draw(); crate::test_ui::pass(1000);
        let main = draw();
        d.cfg().invoke_go(Page::Memory);
        draw(); crate::test_ui::pass(60);
        let going = draw(); save("sliding", &going);
        crate::test_ui::pass(1000);
        let memory = draw();
        assert!(going != main && going != memory, "между страницами — движение");
        d.cfg().invoke_back();
        draw(); crate::test_ui::pass(60); draw();
        d.cfg().invoke_go(Page::Memory);
        let turned = draw();
        assert!(turned != main && turned != memory, "развернулась с места, без рывка");
        crate::test_ui::pass(1000);
        assert!(draw() == memory);
        d.cfg().invoke_back(); draw(); crate::test_ui::pass(1000);
        assert!(draw() == main);
        d.w.global::<Theme>().set_motion(false);
        d.cfg().invoke_go(Page::Memory);
        assert!(draw() == memory, "«Плавные переходы» выключены — сразу");
    }

    /// Чистить нечем (службы нет, отмечен только кэш): вместо пустой «Очистить» — установка службы и свои программы.
    #[test]
    fn stuck_offers_a_way_out() {
        let d = Driver::new(Page::Main);
        d.cfg().set_svc(2); d.cfg().set_system(false); d.cfg().set_stuck(true);
        draw();
        d.tab(3); d.key(Key::Return); d.tab(1); d.key(Key::Return);
        assert_eq!(d.took(), ["clean_own", "install"], "сначала то, что сработает сразу");
        d.cfg().set_svc_wait(true); draw();
        d.key(Key::Return);
        assert!(!d.took().contains(&"install".to_string()), "второе окно UAC не просим");
        // служба есть, но мы не администратор: чинить нечего, остаются свои программы
        let d = Driver::new(Page::Main);
        d.cfg().set_system(false); d.cfg().set_stuck(true);
        draw();
        d.tab(3); d.key(Key::Return);
        assert_eq!(d.took(), ["clean_own"]);
        // «Что чистить»: одно объяснение с кнопкой, области с замком не переключаются
        let d = Driver::new(Page::Areas);
        d.cfg().set_svc(2); d.cfg().set_system(false); d.cfg().set_areas(area_model(Areas::quick(), false, false));
        draw();
        d.tab(2); d.key(Key::Return);
        assert_eq!(d.took(), ["install"]);
        d.tab(2); d.key(Key::Return);
        assert_eq!(d.took(), ["toggle_area 4"], "сразу к «Вашим программам», мимо замков");
    }

    /// «Удалить» службу: сначала последствия, и только второе нажатие удаляет; «Оставить» возвращает как было.
    #[test]
    fn service_removal_asks_first() {
        let answers = |after: usize| {
            let d = Driver::new(Page::Auto);
            d.tab(10); d.key(Key::Return);
            assert!(d.took().is_empty(), "одного нажатия мало");
            save("auto-sure", &draw());
            d.tab(after); d.key(Key::Return);
            d.took()
        };
        assert_eq!([answers(0), answers(1)], [vec![], vec!["remove_service".to_string()]], "под рукой «Оставить», за ним «Удалить»");
    }

    /// Не администратору чужие правила не предлагают менять: ни «Передать», ни «Удалить».
    #[test]
    fn viewer_only_looks() {
        for admin in [true, false] {
            let d = Driver::new(Page::Main);
            d.cfg().set_admin_member(admin); d.cfg().set_svc_dirty(true); draw();
            save(if admin { "dirty" } else { "viewer" }, &draw());
            d.tab(15); d.key(Key::Return);
            assert_eq!(d.took().contains(&"apply_service".to_string()), admin);
        }
    }

    /// Поле сочетания: Tab только показывает рамку, записывает Enter; Esc — передумал, со страницы не уходим.
    #[test]
    fn hotkey_box_is_not_a_trap() {
        let d = Driver::new(Page::Settings);
        let mut n = 0;
        while d.took().is_empty() && n < 12 { n += 1; let f = Driver::new(Page::Settings); f.cfg().set_can_install(false); f.tab(n); f.key(Key::Return); f.text("k".into()); if f.took().iter().any(|l| l.starts_with("hotkey_key")) { break; } }
        assert!(n < 12, "до поля доходит Tab");
        d.tab(n); d.text("k".into());
        assert!(d.took().is_empty(), "рамка — ещё не запись");
        d.key(Key::Return); d.key(Key::Escape);
        assert_eq!((d.took(), d.cfg().get_page()), (vec!["hotkey_cancel".to_string()], Page::Settings));
        d.key(Key::Return); d.key(Key::Tab); d.text("k".into());
        assert!(!d.took().iter().any(|l| l.starts_with("hotkey_key")), "Tab уводит и во время записи");
    }

    #[test]
    fn verdict_is_honest() {
        let v = |freed: u64, whole| verdict(&app::LastClean { freed, was: 0, whole, at: std::time::Instant::now() });
        assert_eq!(v(2 << 30, true), ("Освобождено 2\u{a0}ГБ".into(), 1));
        assert_eq!(v(1000, true), ("Лишнего не нашлось".into(), 3));
        assert_eq!(v(2 << 30, false), ("Освобождено 2\u{a0}ГБ, но не всё".into(), 2));
        assert_eq!(v(0, false), ("Очистить не получилось".into(), 2));
        assert!(!offer(new_version()).contains("0.6.1"), "номер уже стоит в заголовке строки");
    }

    /// Строки обновляются на месте, раскрытые процессы вставляются в середину — остальные строки те же.
    #[test]
    fn rows_change_in_place() {
        let r = |key: &str, pid, child| ProcItem { key: key.into(), pid, child, ..Default::default() };
        let m = sync(Default::default(), vec![r("a", 1, false), r("b", 2, false), r("c", 3, false)]);
        let seen = |m: &ModelRc<ProcItem>| m.iter().map(|r| format!("{}{}{}", r.key, r.pid, if r.child { "-" } else { "" })).collect::<Vec<_>>();
        for want in [
            vec![r("a", 1, false), r("b", 2, false), r("b", 2, true), r("b", 7, true), r("c", 3, false)],
            vec![r("a", 1, false), r("b", 2, false), r("b", 7, true), r("c", 3, false)],
            vec![r("c", 3, false)],
            vec![],
            vec![r("x", 9, false), r("a", 1, false)],
        ] {
            let was = m.clone();
            let m = sync(m.clone(), want.clone());
            assert_eq!(m, was, "модель та же");
            assert_eq!(seen(&m), want.iter().map(|r| format!("{}{}{}", r.key, r.pid, if r.child { "-" } else { "" })).collect::<Vec<_>>());
        }
    }

    #[test]
    fn number_on_the_right_is_the_sorted_one() {
        const MB: u64 = 1 << 20;
        let s = |sort| sizes(300 * MB, 200 * MB, 100 * MB, sort).0;
        assert_eq!([s(0), s(1), s(2), s(3)], ["200\u{a0}МБ", "300\u{a0}МБ", "200\u{a0}МБ", "100\u{a0}МБ"]);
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
        const DARK: [u8; 3] = [0x16, 0x18, 0x1d]; // Theme.backdrop
        const LIGHT: [u8; 3] = [0xf6, 0xf7, 0xf9];
        let theme = |a: &Shared, b: u8| a.borrow_mut().settings.appearance.brightness = b;
        let me = || frame::hwnd_of(win().unwrap().window());
        let go = |p| win().unwrap().global::<Cfg>().invoke_go(p);
        let click = |x, y| {
            use slint::platform::{PointerEventButton::Left, WindowEvent::*};
            let position = slint::LogicalPosition::new(x, y);
            for e in [PointerMoved { position }, PointerPressed { position, button: Left }, PointerReleased { position, button: Left }] { win().unwrap().window().dispatch_event(e); }
        };
        // шаги по очереди: что сделать и через сколько мс — следующий
        let a = app.clone();
        let steps: Vec<(u64, Box<dyn Fn()>)> = vec![
            (1500, { let a = a.clone(); Box::new(move || { theme(&a, 1); open(&a, Page::Main); crate::test_ui::on_top(me()) }) }),
            (900, Box::new(move || { shot("main", me(), DARK); win().unwrap().global::<Cfg>().set_stuck(false) })),
            // раскрытый список порога: у него свои скруглённые углы
            (200, Box::new(move || click(293.0, 613.0))),
            (300, Box::new(move || { shot("list", me(), DARK); win().unwrap().window().dispatch_event(slint::platform::WindowEvent::KeyPressed { text: slint::platform::Key::Escape.into() }) })),
            (200, Box::new(move || go(Page::Programs))),
            (400, Box::new(move || { shot("programs", me(), DARK); click(100.0, 194.0) })),
            (400, Box::new(move || { shot("program-open", me(), DARK); assert!(OPEN.with(|o| o.borrow().len() == 1)); go(Page::Settings) })),
            (400, Box::new(move || { shot("settings", me(), DARK); go(Page::Auto) })),
            (400, Box::new(move || { shot("auto", me(), DARK); go(Page::Areas) })),
            (400, Box::new(move || { shot("areas", me(), DARK); go(Page::Memory) })),
            (400, { let a = a.clone(); Box::new(move || { shot("memory", me(), DARK); theme(&a, 2); open(&a, Page::Main) }) }),
            // щелчок по значку при окне впереди закрывает его
            (200, { let a = a.clone(); Box::new(move || { shot("main-light", me(), LIGHT); FOCUS.with(|f| f.set((true, None))); toggle(&a); assert!(win().is_none()) }) }),
            (900, { let a = a.clone(); Box::new(move || { theme(&a, 1); crate::menu::show(&a) }) }),
            (0, Box::new(move || { assert!(crate::menu::hwnd() != 0, "меню само закрылось"); shot("menu", crate::menu::hwnd(), [0x22, 0x25, 0x2c]); slint::quit_event_loop().unwrap() })),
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
        let own = Areas { own_ws: true, ..Areas::default() };
        assert_eq!(hint(2, false, Areas::deep(), false), "Только программы, на миг подтормозят");
        assert_eq!(hint(2, false, own, false), "", "программы чистим и сами");
        assert_eq!(hint(2, false, Areas::deep(), true), "", "с правами администратора служба не нужна");
        assert_eq!(hint(1, true, Areas::deep(), false), "");
        assert!(hint(1, false, Areas::deep(), false).contains("служба"));
        assert!(hint(6, true, Areas::deep(), false).contains("обновите"));
        assert!(hint(1, true, Areas::default(), true).contains("Ничего не отмечено"));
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
    fn tray_off_means_off() {
        let on = Auto::default();
        assert_eq!((auto_text(on, true), auto_text(on, false)), ("при 90 %".into(), "при 90 % и каждые 30 мин".into()));
        let timer = picked(on, 0, 0);
        assert_eq!((auto_text(timer, true), auto_text(timer, false)), ("каждые 30 мин".into(), "каждые 30 мин".into()), "порог выключен, но таймер чистит");
        let off = from_tray(on, 0);
        assert!(!off.enabled && auto_text(off, true) == "выкл", "«выкл» в трее — и без таймера");
        let back = from_tray(off, 80);
        assert_eq!((current(back, 0), current(back, 2)), (80, 30), "включили — таймер на месте");
    }

    #[test]
    fn own_set_survives() {
        let mut s = rustyram::settings::Settings { areas: Areas { registry: false, ..Areas::deep() }, ..Default::default() };
        let own = s.areas;
        assert_eq!(own.preset(), Preset::Custom);
        pick_preset(&mut s, 0);
        assert_eq!(s.areas, Areas::quick());
        pick_preset(&mut s, 1);
        pick_preset(&mut s, 2);
        assert_eq!(s.areas, own, "«Своя» вернулась");
    }

    #[test]
    fn list_footer_admits_it_is_cut() {
        assert_eq!(footer(5, 5, 29, 4 << 30), "Программ: 5, 29 процессов, в памяти 4\u{a0}ГБ");
        assert_eq!(footer(40, 63, 90, 0), "Показаны 40 из 63, остальные найдёт поиск");
    }

    #[test]
    fn dropdown_values() {
        assert_eq!(choices(THRESHOLDS, 88), [0, 60, 70, 75, 80, 85, 88, 90, 95]);
        assert_eq!(choices(COOLDOWNS, 5), COOLDOWNS);
        assert!(!pick_values(Auto::default(), 0).contains(&0), "в окне выключает переключатель, а не строка «выкл»");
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
        // выключили таймер — в списке остаётся прежнее значение, к нему и вернёмся
        let was = picked(picked(Auto::default(), 2, 45), 2, 0);
        assert_eq!((current(was, 2), shown(was, 2)), (0, 45));
        assert_eq!(shown(Auto { threshold_on: false, threshold_pct: 75, ..Auto::default() }, 0), 75);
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
        assert!(st.locked && !st.checked && st.hint == "Нужна служба", "недоступное — с замком и без галочки");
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
